import { api } from "../api";
import type { Household } from "../api";
import { commitName, commitOptionalAmount } from "../commit";
import { Commit, ErrorText, Field, Loading, Panel, input, useAction, useData } from "../ui";
import { RATE_ERROR, RATE_HINT, StateSelect, rateInBps, stateCode } from "../us-states";

/** Birth dates, filing status and state. Taxes and retirement plans both use these, so the editor is on Settings as well as Retirement. */
export function HouseholdPanel() {
  const household = useData(() => api.household(), []);
  const action = useAction();
  const h = household.data;
  if (!h) return <><ErrorText>{household.error}</ErrorText><Loading when={household.loading} /></>;
  const save = (next: Household) => action.commit(async () => { await api.saveHousehold(next); household.setData(next); });
  const setPerson = (id: string, patch: Partial<Household["people"][number]>) =>
    save({ ...h, people: h.people.map(p => p.id === id ? { ...p, ...patch } : p) });
  return (
    <Panel title="Household">
      <p className="mb-3 text-sm text-slate-400">Used by retirement plans and taxes. RMDs and age deductions follow these birth dates.</p>
      <div className="flex flex-wrap items-end gap-3">
        {h.people.map((p, i) => (
          <div key={p.id} className="flex items-end gap-2">
            <Field label={`Person ${i + 1}`}><Commit label={`Person ${i + 1} name`} className={`${input} w-32 py-1`} value={p.name} onCommit={t => commitName(t, name => setPerson(p.id, { name }))} /></Field>
            <Field label="Born"><Commit label={`${p.name} birth date`} type="date" className={`${input} py-1`} value={p.birth_date ?? ""} onCommit={t => setPerson(p.id, { birth_date: t || null })} /></Field>
          </div>
        ))}
        <Field label="Filing status">
          <select className={`${input} py-1`} value={h.filing_status} onChange={e => save({ ...h, filing_status: e.target.value })}>
            <option value="married_filing_jointly">Married filing jointly</option>
            <option value="single">Single</option>
          </select>
        </Field>
        <Field label="State">
          <StateSelect value={h.state} emptyLabel="No state selected"
            onChange={state => save({ ...h, state, state_tax_override_bps: state ? h.state_tax_override_bps : null })} />
        </Field>
      </div>
      <div className="mt-3 grid max-w-2xl gap-3 sm:grid-cols-2">
        <Field label="Effective state tax rate % (optional)" hint={RATE_HINT}>
          <Commit label="Effective state tax rate %" className={`${input} w-28 py-1`}
            value={h.state_tax_override_bps == null ? "" : String(h.state_tax_override_bps / 100)}
            onCommit={text => {
              if (!text.trim()) return save({ ...h, state_tax_override_bps: null });
              if (!stateCode(h.state)) return "Choose a state to use an effective rate.";
              const bps = rateInBps(text);
              return bps === null ? RATE_ERROR : save({ ...h, state_tax_override_bps: bps });
            }} />
        </Field>
        <Field label="Target monthly spending floor (optional)" hint="Used as a minimum when Aureum drafts a retirement plan.">
          <Commit label="Target monthly spending floor" className={`${input} w-36 py-1`}
            value={h.monthly_spending_floor ?? ""}
            onCommit={text => commitOptionalAmount(text, floor => save({ ...h, monthly_spending_floor: floor }))} />
        </Field>
      </div>
      <ErrorText>{action.error}</ErrorText>
    </Panel>
  );
}
