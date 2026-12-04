import { api } from "../api";
import type { IncomeWatch, WatchedIncome } from "../api";
import { ErrorText, Money, Panel, useData } from "../ui";

const tone: Record<WatchedIncome["status"], string> = { on_track: "text-emerald-300", changed: "text-amber-300", late: "text-rose-300" };
const label: Record<WatchedIncome["status"], string> = { on_track: "On track", changed: "Changed", late: "Late" };

function Rows({ streams }: { streams: WatchedIncome[] }) {
  return (
    <div className="overflow-x-auto">
      <table className="text-sm">
        <thead><tr><th>Payment</th><th>Into</th><th>Last</th><th className="text-right">Amount</th><th>Status</th><th></th></tr></thead>
        <tbody>{streams.map(s => (
          <tr key={`${s.name}-${s.account}`}>
            <td className="whitespace-nowrap">{s.name}</td>
            <td className="text-slate-400">{s.account}</td>
            <td className="whitespace-nowrap">{s.last_date}</td>
            <td className="text-right"><Money value={s.last_amount} /></td>
            <td className={`whitespace-nowrap ${tone[s.status]}`}>{label[s.status]}</td>
            <td className="text-xs text-slate-400">{s.explanation}</td>
          </tr>
        ))}</tbody>
      </table>
    </div>
  );
}

/** Each monthly income payment, whether it came and whether it changed. */
export function IncomeWatchPanel({ mode }: { mode: "all" | "upcoming" | "alerts" }) {
  const watch = useData<IncomeWatch>(() => api.incomeWatch(), [mode]);
  const w = watch.data;
  if (watch.error) return <ErrorText>{watch.error}</ErrorText>;
  const onlyAlerts = mode === "alerts";
  if (!w || (onlyAlerts && w.alerts === 0)) return null;
  const upcoming = w.upcoming.length > 0 && (
    <p className="text-sm text-slate-300">
      Starting later, from your retirement plan: {w.upcoming.map(u => <span key={u.name} className="mr-3">{u.name} in {u.start}, about <Money value={u.monthly} /> a month.</span>)}
    </p>
  );
  if (mode === "upcoming") return upcoming ? <Panel>{upcoming}</Panel> : null;
  const streams = onlyAlerts ? w.streams.filter(s => s.status !== "on_track") : w.streams;
  return (
    <Panel title={onlyAlerts ? "Income to check" : "Recurring income watch"}>
      {!onlyAlerts && (
        <p className="mb-3 max-w-3xl text-sm text-slate-400">
          Every deposit that comes about monthly. A payment is late five days after it was due, and changed when it differs from the one before by more than 1%. Together the last payments come to <Money value={w.monthly_total} /> a month.
        </p>
      )}
      {streams.length === 0 ? <p className="text-sm text-slate-400">No monthly deposits found yet. It takes three months of a payment in an income category.</p> : <Rows streams={streams} />}
      {!onlyAlerts && upcoming && <div className="mt-3">{upcoming}</div>}
    </Panel>
  );
}
