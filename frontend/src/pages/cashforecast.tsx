import { useId, useState } from "react";
import type { FormEvent } from "react";
import { Area, AreaChart, CartesianGrid, ReferenceLine, ResponsiveContainer, Tooltip, XAxis, YAxis } from "recharts";
import { api } from "../api";
import type { CashForecast, ForecastEvent, RecurringBill, RecurringBillsWatch } from "../api";
import type { PageKey } from "../main";
import { formatUsd, isNegative, parseUsd, toNumber, today } from "../money";
import { ErrorText, Field, Loading, Money, Page, Panel, Stat, Tabs, button, chartTooltip, input, quiet, useData } from "../ui";
import type { ReactNode } from "react";

const horizons = [30, 60, 90, 180];
const muted = "text-sm text-[var(--cnd-fg-muted)]";
const badge = "inline-block whitespace-nowrap rounded-full px-2 py-0.5 text-xs font-medium";
const success = "bg-[var(--cnd-success-soft)] text-[var(--cnd-success)]";
const warning = "bg-[var(--cnd-warning-soft)] text-[var(--cnd-warning)]";
const danger = "bg-[var(--cnd-danger-soft)] text-danger";

const billStatus: Record<RecurringBill["status"], { label: string; color: string }> = {
  on_track: { label: "On track", color: success },
  changed: { label: "Changed", color: warning },
  overdue: { label: "Overdue", color: danger },
};

const eventKind: Record<ForecastEvent["kind"], { label: string; color: string }> = {
  income: { label: "Inflow", color: success },
  monthly_bill: { label: "Monthly bill", color: warning },
  lumpy_bill: { label: "Lumpy bill", color: danger },
};

function BalanceChart({ forecast }: { forecast: CashForecast }) {
  const points = forecast.daily_points.map(day => ({ ...day, dollars: toNumber(day.balance) }));
  const cushion = toNumber(forecast.cushion);
  const negative = isNegative(forecast.lowest_balance);
  return (
    <Panel title="Projected end-of-day cash">
      <div className="mb-3 text-sm text-[var(--cnd-fg-muted)]">
        Safety cushion <Money value={forecast.cushion} />
      </div>
      <ResponsiveContainer width="100%" height={280}>
        <AreaChart data={points} margin={{ top: 12, right: 14, bottom: 4, left: 0 }}>
          <CartesianGrid stroke="var(--cnd-line)" vertical={false} />
          <XAxis dataKey="date" stroke="var(--cnd-fg-muted)" tickFormatter={(date: string) => date.slice(5)} minTickGap={24} />
          <YAxis width={88} stroke="var(--cnd-fg-muted)" domain={["auto", "auto"]}
            tickFormatter={(value: number) => formatUsd(value.toFixed(2)).replace(/\.00$/, "")} />
          <Tooltip {...chartTooltip} formatter={(value, _name, item) => [
            formatUsd(item.payload?.balance ?? String(value)), "Projected balance",
          ]} />
          <Area dataKey="dollars" type="stepAfter" stroke="var(--cnd-accent)" strokeWidth={2}
            fill="var(--cnd-accent-soft)" isAnimationActive={false} />
          <ReferenceLine y={cushion} ifOverflow="extendDomain" stroke="var(--cnd-warning)" strokeDasharray="6 4"
            label={{ value: negative && cushion === 0 ? "Cushion / $0" : "Cushion", position: "insideBottomRight", fill: "var(--cnd-warning)" }} />
          {negative && cushion > 0 && (
            <ReferenceLine y={0} ifOverflow="extendDomain" stroke="var(--cnd-danger)"
              label={{ value: "$0", position: "insideBottomLeft", fill: "var(--cnd-danger)" }} />
          )}
        </AreaChart>
      </ResponsiveContainer>
      <details className="mt-2">
        <summary className="cursor-pointer text-sm text-[var(--cnd-accent-text)]">View daily balances</summary>
        <div className="mt-2 max-h-72 overflow-auto" tabIndex={0} role="region" aria-label="Projected daily balances">
          <table className="w-full text-sm">
            <caption className="sr-only">Projected cash by day</caption>
            <thead><tr><th scope="col">Date</th><th scope="col" className="text-right">Daily change</th><th scope="col" className="text-right">Closing balance</th></tr></thead>
            <tbody>
              {forecast.daily_points.map(day => (
                <tr key={day.date}>
                  <th scope="row"><time dateTime={day.date}>{day.date}</time></th>
                  <td className="text-right"><Money value={day.delta} /></td>
                  <td className="text-right"><Money value={day.balance} /></td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </details>
    </Panel>
  );
}

function Projection({ days, cushionCents, asOf, bills }: { days: number; cushionCents: number; asOf: string; bills: ReactNode }) {
  const { data: forecast, error, loading } = useData(() => api.cashForecast({ today: asOf, days, cushionCents }), [asOf, days, cushionCents]);
  if (error) return <ErrorText>{error}</ErrorText>;
  if (!forecast) return <Loading when={loading} />;
  return (
    <>
      <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
        <Stat label="Starting cash" value={forecast.starting_balance} />
        <Stat label={`Cash in ${forecast.horizon_days} days`} value={forecast.ending_balance} signed />
        <div className="panel space-y-1 !p-4">
          <p className={muted}>Lowest projected balance</p>
          <p className="text-2xl font-semibold"><Money value={forecast.lowest_balance} signed /></p>
          <div className="flex flex-wrap items-center gap-2">
            <time className={muted} dateTime={forecast.lowest_date}>{forecast.lowest_date}</time>
            {forecast.below_cushion_days > 0 && <span className={`${badge} ${warning}`}>Below cushion</span>}
          </div>
        </div>
        <div className="panel !p-4">
          <p className={muted}>Expected in and out</p>
          <dl className="mt-1 grid grid-cols-[1fr_auto] gap-x-2 text-sm">
            <dt>In</dt><dd className="text-right text-[var(--cnd-success)]"><Money value={forecast.expected_inflows} /></dd>
            <dt>Out</dt><dd className="text-right"><Money value={forecast.expected_outflows} /></dd>
            <dt>Net change</dt><dd className="text-right"><Money value={forecast.net_change} signed /></dd>
          </dl>
        </div>
      </div>
      {forecast.warnings.length > 0 && (
        <ul aria-label="Forecast notices" className="list-disc space-y-1 rounded-lg border border-line-input bg-surface-sunken py-3 pl-8 pr-4 text-sm">
          {forecast.warnings.map(warning => <li key={warning}>{warning}</li>)}
        </ul>
      )}
      <Tabs id="cashforecast" tabs={[
        { key: "chart", label: "Daily cash", content: <BalanceChart forecast={forecast} /> },
        { key: "events", label: `Upcoming (${forecast.events.length})`, content: (
      <Panel title="Upcoming deposits and bills">
        {forecast.events.length === 0 ? (
          <p className={muted}>There are no scheduled events in this window.</p>
        ) : (
          <div className="sticky-head max-h-[60vh] overflow-auto" tabIndex={0} role="region" aria-label="Upcoming deposits and bills">
            <table className="w-full text-sm">
              <caption className="sr-only">Upcoming scheduled events and balances</caption>
              <thead>
                <tr><th scope="col">Date</th><th scope="col">Event</th><th scope="col">Type</th><th scope="col" className="text-right">Amount</th><th scope="col" className="text-right">Running balance</th></tr>
              </thead>
              <tbody>
                {forecast.events.map((event, i) => {
                  const kind = eventKind[event.kind];
                  return (
                    <tr key={i}>
                      <td className="whitespace-nowrap"><time dateTime={event.date}>{event.date}</time></td>
                      <th scope="row" className="text-fg">{event.name}<div className={muted}>{event.category}</div></th>
                      <td><span className={`${badge} ${kind.color}`}>{kind.label}</span></td>
                      <td className="text-right"><Money value={event.amount_cents} signed /></td>
                      <td className="text-right"><Money value={event.running_balance} /></td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </Panel>
        ) },
        { key: "bills", label: "Monthly bills", content: bills },
      ]} />
    </>
  );
}

function MonthlyBills({ watch, navigate }: { watch: RecurringBillsWatch; navigate: (page: PageKey) => void }) {
  return (
    <Panel title="Monthly bills Aureum found" actions={watch.bills.length ? (
      <p className={muted}>Expected monthly total <Money value={watch.monthly_total} /></p>
    ) : undefined}>
      {watch.bills.length === 0 ? (
        <div className="space-y-3">
          <p className={muted}>Aureum looks for at least two posted expenses about a month apart. Import recent bank or card history and categorize the bills as expenses.</p>
          <button type="button" className={quiet} onClick={() => navigate("import")}>Import transactions</button>
        </div>
      ) : (
        <div className="overflow-x-auto">
          <table className="w-full text-sm">
            <caption className="sr-only">Detected monthly bills and their latest charges</caption>
            <thead>
              <tr><th scope="col">Bill</th><th scope="col" className="text-right">Last paid</th><th scope="col" className="text-right">Expected</th><th scope="col">Status</th></tr>
            </thead>
            <tbody>
              {watch.bills.map((bill, i) => {
                const status = billStatus[bill.status];
                return (
                  <tr key={bill.key ?? `${bill.name}-${bill.account}-${i}`}>
                    <th scope="row" className="text-fg">{bill.name}<div className={muted}>{bill.category} · {bill.account}{bill.tracked && " · Tracked"}</div></th>
                    <td className="text-right">
                      <Money value={bill.last_amount} />
                      <div className={muted}><time dateTime={bill.last_date}>{bill.last_date}</time></div>
                    </td>
                    <td className="text-right">
                      <Money value={bill.expected_amount} />
                      <div className={muted}><time dateTime={bill.next_due_date}>{bill.next_due_date}</time></div>
                    </td>
                    <td>
                      <span className={`${badge} ${status.color}`}>{status.label}</span>
                      <p className={`mt-1 ${muted}`}>{bill.explanation}</p>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
    </Panel>
  );
}

export function CashForecastPage({ navigate }: { navigate: (page: PageKey) => void }) {
  const [asOf] = useState(today);
  const [days, setDays] = useState(90);
  const [cushionCents, setCushionCents] = useState(0);
  const [draft, setDraft] = useState("0.00");
  const [cushionError, setCushionError] = useState("");
  const errorId = useId();
  const bills = useData(() => api.recurringBills(asOf), [asOf]);

  function applyCushion(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const amount = parseUsd(draft);
    if (amount === null || isNegative(amount)) {
      setCushionError("Enter zero or a positive dollar amount, such as 1,234.56.");
      return;
    }
    const cents = Number(amount.replace(".", ""));
    if (!Number.isSafeInteger(cents)) {
      setCushionError("Enter a smaller safety cushion.");
      return;
    }
    setCushionError("");
    setCushionCents(cents);
  }

  return (
    <Page title="Cash forecast">
      <Panel>
        <form onSubmit={applyCushion} className="flex flex-wrap items-end gap-3">
          <Field label="Forecast horizon">
            <select className={input} value={days} onChange={e => setDays(Number(e.target.value))}>
              {horizons.map(horizon => <option key={horizon} value={horizon}>{horizon} days</option>)}
            </select>
          </Field>
          <Field label="Safety cushion ($)">
            <input className={`${input} w-44`} inputMode="decimal" value={draft} onChange={e => setDraft(e.target.value)}
              aria-invalid={!!cushionError} aria-describedby={cushionError ? errorId : undefined} />
          </Field>
          <button type="submit" className={button}>Apply cushion</button>
          <p className={`${muted} min-w-64 flex-1`}>As of <time dateTime={asOf}>{asOf}</time>, from balances in checking, savings and cash accounts, with expected deposits and recurring bills on their usual dates.</p>
        </form>
        {cushionError && <p id={errorId} role="alert" className="mt-2 text-danger">{cushionError}</p>}
      </Panel>
      <Projection key={`${days}-${cushionCents}`} days={days} cushionCents={cushionCents} asOf={asOf} bills={<>
        <Loading when={bills.loading} />
        <ErrorText>{bills.error}</ErrorText>
        {bills.data && <MonthlyBills watch={bills.data} navigate={navigate} />}
      </>} />
    </Page>
  );
}
