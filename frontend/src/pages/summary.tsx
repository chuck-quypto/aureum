import { useState } from "react";
import { api } from "../api";
import type { HouseholdSummary as Summary, IncomeKind } from "../api";
import { ErrorText, Loading, Money, Page, Panel, button, input, quiet, useAction, useData } from "../ui";

const kinds: Record<IncomeKind, string> = { social_security: "Social Security", pension: "Pension", deferred_comp: "Deferred compensation", other: "Other" };
const treatments: Record<string, string> = { traditional: "Pre-tax (traditional)", roth: "Roth", taxable: "Taxable", hsa: "HSA" };

/** One printable page a spouse could manage the household's money from. */
export function HouseholdSummary() {
  const data = useData(() => api.householdSummary(), []);
  const [saved, setSaved] = useState<Summary | null>(null);
  const [editing, setEditing] = useState(false);
  const [contacts, setContacts] = useState<Record<string, string>>({});
  const [notes, setNotes] = useState("");
  const action = useAction();
  const s = saved ?? data.data;

  function edit() {
    if (!s) return;
    setContacts(Object.fromEntries([...s.accounts, ...s.streams].map(x => [x.key, x.contact])));
    setNotes(s.notes);
    setEditing(true);
  }
  async function save() {
    const r = await action.run(() => api.saveSummaryNotes({ contacts, notes }));
    if (r) { setSaved(r); setEditing(false); }
  }
  const who = (key: string, current: string, label: string) => editing
    ? <input aria-label={`Whom to call about ${label}`} className={`${input} w-full py-1`} value={contacts[key] ?? ""} placeholder="Phone, website, advisor"
        onChange={e => setContacts({ ...contacts, [key]: e.target.value })} />
    : current || <span className="text-slate-500">Not entered</span>;

  return (
    <Page title="Household summary" actions={<>
      {editing
        ? <><button className={button} disabled={action.busy} onClick={save}>Save</button><button className={quiet} onClick={() => setEditing(false)}>Cancel</button></>
        : <button className={quiet} onClick={edit} disabled={!s}>Edit whom to call and notes</button>}
      <button className={quiet} onClick={() => window.print()}>Print</button>
    </>}>
      <ErrorText>{data.error || action.error}</ErrorText>
      <Loading when={!s && !data.error} />
      {s && (
        <>
          <p className="text-sm text-slate-400">
            {s.people.map(p => p.name).join(" and ")}. Everything Aureum knows as of {s.as_of}: every account and where it is held, the income that comes in, whom to call, and the plan.
          </p>
          {s.warnings.length > 0 && <ul className="list-disc pl-5 text-sm text-amber-200 print:hidden">{s.warnings.map(w => <li key={w}>{w}</li>)}</ul>}

          <Panel title="Accounts">
            <table className="w-full text-sm">
              <thead><tr className="text-left text-slate-400"><th>Account</th><th>Held at</th><th>Type</th><th>Owner</th><th className="text-right">Balance</th><th className="pl-3">Whom to call</th></tr></thead>
              <tbody>
                {s.accounts.map(a => (
                  <tr key={a.key} className="border-t border-slate-800 align-top">
                    <td className="py-1.5 pr-3">{a.name}{a.mask ? <span className="text-slate-400"> ···{a.mask}</span> : null}</td>
                    <td className="pr-3">{a.institution ?? "–"}</td>
                    <td className="pr-3">{a.kind}{a.tax_treatment && treatments[a.tax_treatment] ? <div className="text-xs text-slate-400">{treatments[a.tax_treatment]}</div> : null}</td>
                    <td className="pr-3">{a.owner ?? "–"}</td>
                    <td className="text-right">{a.balance === null ? "–" : <Money value={a.balance} />}{a.balance_as_of ? <div className="text-xs text-slate-400">{a.balance_as_of}</div> : null}</td>
                    <td className="pl-3">{who(a.key, a.contact, a.name)}</td>
                  </tr>
                ))}
                <tr className="border-t border-slate-700 font-medium"><td className="py-1.5" colSpan={4}>Total of the balances</td><td className="text-right"><Money value={s.total} /></td><td /></tr>
              </tbody>
            </table>
          </Panel>

          <Panel title="Income">
            <table className="w-full text-sm">
              <thead><tr className="text-left text-slate-400"><th>Income</th><th>Whose</th><th className="text-right">Monthly</th><th className="pl-3">If its owner dies</th><th className="pl-3">Whom to call</th></tr></thead>
              <tbody>
                {s.streams.map(x => (
                  <tr key={x.key} className="border-t border-slate-800 align-top">
                    <td className="py-1.5 pr-3">{x.name}<div className="text-xs text-slate-400">{kinds[x.kind]}, from {x.start}{x.end ? ` to ${x.end}` : ""}</div></td>
                    <td className="pr-3">{x.owner}</td>
                    <td className="text-right"><Money value={x.monthly} /></td>
                    <td className="pl-3 text-slate-300">{x.if_owner_dies}</td>
                    <td className="pl-3">{who(x.key, x.contact, x.name)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </Panel>

          <Panel title="A typical month">
            <dl className="grid max-w-md grid-cols-[1fr_auto] gap-x-4 gap-y-1 text-sm">
              <dt className="text-slate-400">Income into the bank</dt><dd className="text-right"><Money value={s.monthly.income} /></dd>
              <dt className="text-slate-400">Everyday spending</dt><dd className="text-right"><Money value={s.monthly.everyday} /></dd>
              <dt className="text-slate-400">Decum spending</dt><dd className="text-right"><Money value={s.monthly.big_ticket} /></dd>
            </dl>
            <p className="mt-2 text-xs text-slate-400">Averages over the last {s.monthly.months} month{s.monthly.months === 1 ? "" : "s"}.</p>
          </Panel>

          {s.plan && (
            <Panel title="The plan">
              <p className="text-sm">
                The plan "{s.plan.name}" spends <Money value={s.plan.monthly_spending} /> a month this year, before income tax.{" "}
                {s.plan.runs_short ? `On its assumptions money runs short in ${s.plan.runs_short}.` : <>On its assumptions the money lasts through {s.plan.last_year}, with <Money value={s.plan.ending_today} /> left in today's dollars.</>}
              </p>
            </Panel>
          )}

          <Panel title="Other things to know">
            {editing
              ? <textarea aria-label="Other things to know" className={`${input} h-40 w-full`} value={notes} placeholder="The lawyer and the will, the accountant, where the papers and passwords are kept"
                  onChange={e => setNotes(e.target.value)} />
              : s.notes ? <p className="whitespace-pre-wrap text-sm">{s.notes}</p> : <p className="text-sm text-slate-500">Nothing entered yet.</p>}
          </Panel>
        </>
      )}
    </Page>
  );
}
