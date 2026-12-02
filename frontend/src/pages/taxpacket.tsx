import { useState } from "react";
import { api } from "../api";
import type { PacketFigures, TaxPacket as Packet } from "../api";
import { formatUsd, isNegative, parseUsd } from "../money";
import { ErrorText, Field, FieldInput, Loading, Money, Panel, button, input, quiet, useAction, useData } from "../ui";

const taxedAs: Record<string, string> = {
  social_security: "Social Security", ordinary: "Ordinary", qualified_dividends: "Qualified dividends", short_term_gains: "Short-term gains", capital_gains: "Long-term gains",
};

/** Before May the packet is for the year just ended; after, for this one. */
function defaultYear(today = new Date()) {
  return today.getMonth() < 4 ? today.getFullYear() - 1 : today.getFullYear();
}

const FIELDS: [key: keyof PacketFigures, label: string, signed?: boolean][] = [
  ["realized_gains", "Long-term capital gains (net; negative for a loss)", true],
  ["short_term_gains", "Short-term capital gains (net)", true],
  ["federal_withholding", "Federal tax withheld"],
  ["federal_estimates_paid", "Federal estimated payments"],
  ["virginia_withholding", "Virginia tax withheld"],
  ["virginia_estimates_paid", "Virginia estimated payments"],
];

/** The figures only the forms have, typed for the packet's own year. */
function Figures({ packet, onSaved }: { packet: Packet; onSaved: (p: Packet) => void }) {
  const current: PacketFigures = {
    realized_gains: packet.income.find(l => l.label === "Long-term capital gains")?.amount ?? null,
    short_term_gains: packet.income.find(l => l.label === "Short-term capital gains")?.amount ?? null,
    federal_withholding: packet.payments.find(x => x.label === "Federal tax withheld")?.amount ?? null,
    federal_estimates_paid: packet.payments.find(x => x.label === "Federal estimated payments")?.amount ?? null,
    virginia_withholding: packet.payments.find(x => x.label === "Virginia tax withheld")?.amount ?? null,
    virginia_estimates_paid: packet.payments.find(x => x.label === "Virginia estimated payments")?.amount ?? null,
  };
  const virginia = packet.payments.some(x => x.label.startsWith("Virginia"));
  const [text, setText] = useState<Record<string, string>>(() =>
    Object.fromEntries(FIELDS.map(([k]) => [k, current[k] === null ? "" : formatUsd(current[k])])));
  const action = useAction();
  const fields = FIELDS.map(([key, label, signed]) => {
    const amount = parseUsd(text[key]);
    let error = "";
    if ((amount === null && text[key].trim() !== "") || (!signed && isNegative(amount))) {
      error = signed
        ? "Enter a dollar amount, such as 1,234.56."
        : "Enter zero or a positive dollar amount, such as 1,234.56.";
    }
    return { key, label, amount, error };
  });
  return (
    <details className="rounded-lg border border-slate-800 p-3" open={packet.missing.length > 0}>
      <summary className="cursor-pointer font-medium">Figures from your forms for {packet.year}</summary>
      <div className="mt-3 grid gap-3 sm:grid-cols-2">
        {fields.filter(({ key }) => virginia || !key.startsWith("virginia")).map(({ key, label, error }) => (
          <Field key={key} label={label}>
            <FieldInput label={label} error={error} className={`${input} w-48`} value={text[key]} placeholder="Not entered"
              onChange={e => setText({ ...text, [key]: e.target.value })} />
          </Field>
        ))}
      </div>
      <button className={`${button} mt-3`} disabled={action.busy || fields.some(({ error }) => error)} onClick={async () => {
        const figures = Object.fromEntries(fields.map(({ key, amount }) => [key, amount])) as PacketFigures;
        const saved = await action.run(() => api.saveTaxPacketFigures(packet.year, figures));
        if (saved) onSaved(saved);
      }}>Save for {packet.year}</button>
      <ErrorText>{action.error}</ErrorText>
    </details>
  );
}

/** Everything the return needs from Aureum, the forms to expect, and what's missing. */
export function TaxPacket() {
  const [year, setYear] = useState(defaultYear);
  const packet = useData(() => api.taxPacket(year), [year]);
  const [saved, setSaved] = useState<Packet | null>(null);
  // Only the selected year's packet, never one still showing from before.
  const p = saved?.year === year ? saved : packet.data?.year === year ? packet.data : null;
  const thisYear = new Date().getFullYear();
  return (
    <Panel title={`Tax packet for ${year}`} actions={<>
      <select aria-label="Tax year" className={`${input} w-28`} value={year} onChange={e => setYear(Number(e.target.value))}>
        {[thisYear, thisYear - 1, thisYear - 2].map(y => <option key={y} value={y}>{y}</option>)}
      </select>
      <button className={quiet} onClick={() => window.print()}>Print</button>
    </>}>
      <ErrorText>{packet.error}</ErrorText>
      <Loading when={!p && !packet.error} />
      {p && (
        <div className="space-y-6">
          <p className="text-sm text-slate-400">
            {p.complete ? `Everything Aureum has for the ${p.year} return.` : `${p.year} isn't over; figures run through ${p.as_of}.`} Where a form arrives, its figure wins.
          </p>

          {p.missing.length > 0 && (
            <div className="rounded-lg border border-amber-800 bg-amber-950/40 p-3">
              <h3 className="font-medium text-amber-100">Still to enter or look up</h3>
              <ul className="mt-1 list-disc pl-5 text-sm text-amber-100">{p.missing.map(m => <li key={m}>{m}</li>)}</ul>
            </div>
          )}

          <div className="print:hidden"><Figures key={`${p.year}-${p.as_of}`} packet={p} onSaved={setSaved} /></div>

          <section>
            <h3 className="font-medium">Income</h3>
            <table className="mt-1 w-full text-sm">
              <thead><tr className="text-left text-slate-400"><th>Line</th><th>Taxed as</th><th>Form</th><th className="text-right">Amount</th></tr></thead>
              <tbody>
                {p.income.map(l => (
                  <tr key={l.label} className="border-t border-slate-800 align-top">
                    <td className="py-1.5">{l.label}<div className="text-xs text-slate-400">{l.source}</div></td>
                    <td>{taxedAs[l.taxed_as] ?? l.taxed_as}</td>
                    <td>{l.form}</td>
                    <td className="text-right">{l.amount === null ? <span className="text-slate-400">Not entered</span> : <Money value={l.amount} />}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </section>

          <section>
            <h3 className="font-medium">Tax paid during the year</h3>
            <table className="mt-1 text-sm">
              <tbody>
                {p.payments.map(x => (
                  <tr key={x.label} className="border-t border-slate-800">
                    <td className="py-1.5 pr-6">{x.label}</td>
                    <td className="text-right">{x.amount === null ? <span className="text-slate-400">Not entered</span> : <Money value={x.amount} />}</td>
                  </tr>
                ))}
              </tbody>
            </table>
            {p.agency_payments.length > 0 && (
              <>
                <p className="mt-3 text-sm text-slate-400">Payments to tax agencies in your transactions, through 31 January {p.year + 1}:</p>
                <table className="mt-1 text-sm">
                  <tbody>
                    {p.agency_payments.map((a, i) => (
                      <tr key={i} className="border-t border-slate-800">
                        <td className="py-1.5 pr-4">{a.date}</td><td className="pr-4">{a.description}</td><td className="pr-4 text-slate-400">{a.account}</td>
                        <td className="text-right"><Money value={a.amount} /></td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </>
            )}
          </section>

          {p.spending.length > 0 && (
            <section>
              <h3 className="font-medium">Spending the return may ask about</h3>
              <table className="mt-1 w-full text-sm">
                <tbody>
                  {p.spending.map(s => (
                    <tr key={s.label} className="border-t border-slate-800 align-top">
                      <td className="py-1.5">{s.label}<div className="text-xs text-slate-400">{s.count} transaction{s.count === 1 ? "" : "s"}. {s.source}</div></td>
                      <td className="text-right"><Money value={s.amount} /></td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </section>
          )}

          <section>
            <h3 className="font-medium">Forms to expect</h3>
            <table className="mt-1 w-full text-sm">
              <thead><tr className="text-left text-slate-400"><th>Form</th><th>From</th><th>For</th></tr></thead>
              <tbody>
                {p.forms.map((f, i) => (
                  <tr key={i} className="border-t border-slate-800"><td className="py-1.5 pr-4">{f.form}</td><td className="pr-4">{f.from}</td><td>{f.covers}</td></tr>
                ))}
              </tbody>
            </table>
          </section>

          {p.notes.length > 0 && <ul className="list-disc pl-5 text-sm text-slate-400">{p.notes.map(n => <li key={n}>{n}</li>)}</ul>}
        </div>
      )}
    </Panel>
  );
}
