import { api } from "../api";
import { ErrorText, Loading, Money, Panel, quiet, useData } from "../ui";

const percent = (p: number | null) => (p === null ? "–" : `${Math.round(p)}%`);

/** The current plan beside the same plan with either spouse dying this year. */
export function SurvivorView() {
  const data = useData(() => api.survivorView(), []);
  const v = data.data;
  return (
    <Panel title="If one of you dies" actions={<button className={quiet} onClick={() => data.reload()}>Refresh</button>}>
      <ErrorText>{data.error}</ErrorText>
      <Loading when={!v && !data.error} />
      {v && (
        <div className="space-y-5">
          <p className="text-sm text-slate-400">
            The plan "{v.plan_name}" as it stands, and with each of you dying at the end of {v.death_year}. From {v.death_year + 1} the survivor files
            single, keeps the larger Social Security benefit, keeps the pensions and payouts, and takes over the traditional accounts.
          </p>
          <div className={`grid gap-3 ${v.scenarios.length > 1 ? "md:grid-cols-3" : ""}`}>
            {v.scenarios.map(s => {
              const first = s.years[0];
              return (
                <div key={s.label} className={`rounded-lg border p-3 ${s.dies ? "border-slate-800" : "border-sky-800"}`}>
                  <h3 className="font-medium">{s.label}</h3>
                  {first && (
                    <dl className="mt-2 grid grid-cols-[1fr_auto] gap-x-3 gap-y-1 text-sm">
                      <dt className="text-slate-400">Income in {first.year}</dt><dd className="text-right"><Money value={first.income} /></dd>
                      {s.dies && <><dt className="text-slate-400">Income lost</dt><dd className="text-right"><Money value={s.income_lost} /></dd></>}
                      <dt className="text-slate-400">Everyday spending</dt><dd className="text-right"><Money value={first.everyday} /></dd>
                      <dt className="text-slate-400">Income covers</dt><dd className="text-right font-medium">{percent(first.coverage_percent)}</dd>
                      <dt className="text-slate-400">Income tax ({first.joint ? "joint" : "single"})</dt><dd className="text-right"><Money value={first.income_tax} /></dd>
                    </dl>
                  )}
                  <dl className="mt-3 grid grid-cols-[1fr_auto] gap-x-3 gap-y-1 border-t border-slate-800 pt-2 text-sm">
                    <dt className="text-slate-400">Money runs short</dt><dd className="text-right">{s.runs_short ?? "Never"}</dd>
                    <dt className="text-slate-400">Left at the plan's end, today's dollars</dt><dd className="text-right"><Money value={s.ending_today} /></dd>
                    <dt className="text-slate-400">Income tax over the plan</dt><dd className="text-right"><Money value={s.lifetime_tax} /></dd>
                  </dl>
                </div>
              );
            })}
          </div>

          {v.scenarios.length > 1 && v.scenarios[0].years.length > 0 && (
            <table className="w-full text-sm">
              <thead>
                <tr className="text-left text-slate-400">
                  <th>Year</th>
                  {v.scenarios.map(s => <th key={s.label} className="text-right" colSpan={2}>{s.label}</th>)}
                </tr>
                <tr className="text-xs text-slate-400">
                  <th />
                  {v.scenarios.map(s => [<th key={`${s.label}-c`} className="text-right">Covered</th>, <th key={`${s.label}-t`} className="text-right">Tax</th>])}
                </tr>
              </thead>
              <tbody>
                {v.scenarios[0].years.map((y, i) => (
                  <tr key={y.year} className="border-t border-slate-800">
                    <td className="py-1.5">{y.year}</td>
                    {v.scenarios.map(s => {
                      const r = s.years[i];
                      return [
                        <td key={`${s.label}-c`} className="text-right">{r ? percent(r.coverage_percent) : "–"}</td>,
                        <td key={`${s.label}-t`} className="text-right">{r ? <Money value={r.income_tax} /> : "–"}</td>,
                      ];
                    })}
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          <p className="text-xs text-slate-400">"Covered" is Social Security and other income over everyday spending, the same measure as the Overview's coverage picture.</p>
          {v.notes.length > 0 && <ul className="list-disc pl-5 text-sm text-slate-400">{v.notes.map(n => <li key={n}>{n}</li>)}</ul>}
        </div>
      )}
    </Panel>
  );
}
