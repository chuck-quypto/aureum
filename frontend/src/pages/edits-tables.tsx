import type { EditsPreview } from "../api";
import { Money } from "../ui";

/** The rules, expected payments and budgets in a preview, as tables. Both the setup guide and the Edits from Claude panel show these. */
export function RuleIncomeBudgetTables({ preview }: { preview: EditsPreview }) {
  return (
    <>
      {(preview.rules ?? []).length > 0 && (
        <div className="overflow-x-auto"><table className="w-full">
          <thead><tr><th>Bank text contains</th><th>Category</th><th className="text-right">Places now</th></tr></thead>
          <tbody>{preview.rules!.map(r => <tr key={r.pattern}><td>{r.pattern}</td><td>{r.category}</td><td className="text-right">{r.places}</td></tr>)}</tbody>
        </table></div>
      )}
      {(preview.expected_payments ?? []).length > 0 && (
        <div className="overflow-x-auto"><table className="w-full">
          <thead><tr><th>Expected payment</th><th>Payer text</th><th>Account</th><th className="text-right">Amount</th><th className="text-right">Day</th><th>From</th></tr></thead>
          <tbody>{preview.expected_payments!.map(p => (
            <tr key={p.name}><td>{p.name}</td><td>{p.payer || "any"}</td><td>{p.account ?? "any"}</td>
              <td className="text-right"><Money value={p.min} />{p.max !== p.min && <> to <Money value={p.max} /></>}</td><td className="text-right">{p.day}</td><td>{p.start_month ?? ""}</td></tr>
          ))}</tbody>
        </table></div>
      )}
      {(preview.budgets ?? []).length > 0 && (
        <div className="overflow-x-auto"><table className="w-full">
          <thead><tr><th>Budget</th><th>Month</th><th className="text-right">Amount</th></tr></thead>
          <tbody>{preview.budgets!.map(b => <tr key={`${b.category} ${b.month}`}><td>{b.category}</td><td>{b.month}</td><td className="text-right"><Money value={b.amount} /></td></tr>)}</tbody>
        </table></div>
      )}
    </>
  );
}
