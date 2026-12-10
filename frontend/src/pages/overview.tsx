import { useFeature } from "../features";
import { api } from "../api";
import { addMonths, formatUsd, monthOf, toNumber } from "../money";
import { useState } from "react";
import { ErrorText, Loading, Page, Panel, Stat, button, quiet, useAction, useData } from "../ui";
import { CoveragePicture, FlowPicture, LumpyPicture, OwnPicture, PlanPicture, TaxRoomPicture } from "./pictures";
import type { PageKey } from "../main";
import { ChangesLine } from "./changes";

/** Saves a read-only copy of these figures for Claude to check, instead of screenshots. */
function SaveCopy({ current }: { current: string }) {
  const action = useAction();
  const [saved, setSaved] = useState("");
  return (
    <div className="text-right">
      <button className={quiet} disabled={action.busy} title="Accounts, balances, imports, monthly cash flow and category totals for the last 2 years"
        onClick={async () => { const path = await action.run(() => api.saveReviewCopy(addMonths(current, -24), current)); if (path) setSaved(path); }}>
        Save a copy for Claude
      </button>
      {saved && <p className="mt-1 text-xs text-emerald-300">Saved to {saved}</p>}
      <ErrorText>{action.error}</ErrorText>
    </div>
  );
}

/** This year's two budgets at a glance: everyday against income, Decum against its budget. */
function TwoBudgetsStrip({ navigate }: { navigate: (page: PageKey) => void }) {
  const year = new Date().getFullYear();
  const { data } = useData(() => api.twoBudgets(year), [year]);
  if (!data) return null;
  const bar = (part: number, whole: number, color: string, mark?: number) => (
    <div className="relative mt-1 h-2 rounded bg-slate-800">
      <div className={`h-2 rounded ${color}`} style={{ width: `${whole > 0 ? Math.min(100, part / whole * 100) : 0}%` }} />
      {mark !== undefined && whole > 0 && <div className="absolute top-0 h-2 w-0.5 bg-slate-200" style={{ left: `${Math.min(100, mark / whole * 100)}%` }} />}
    </div>
  );
  const income = toNumber(data.recurring_income), everyday = toNumber(data.everyday);
  const budget = data.budget ? toNumber(data.budget) : 0, spent = toNumber(data.spent), expected = toNumber(data.expected);
  return (
    <button className="grid w-full gap-4 rounded-lg border border-slate-700 p-4 text-left hover:bg-slate-900 md:grid-cols-2" onClick={() => { try { localStorage.setItem("aureum-tab:budgets", "tiers"); } catch { /* the tab just isn't preselected */ } navigate("budgets"); }}>
      <div>
        <div className="flex justify-between text-sm"><span className="text-accent-text">Everyday {year}</span><span>{formatUsd(data.everyday)} of {formatUsd(data.recurring_income)} income</span></div>
        {bar(everyday, Math.max(income, everyday), everyday > income ? "bg-rose-400" : "bg-emerald-400")}
        {toNumber(data.loan_balance) > 0 && <div className="mt-1 text-xs text-amber-200">{formatUsd(data.loan_balance)} owed to Decum</div>}
      </div>
      <div>
        <div className="flex justify-between text-sm"><span className="text-amber-200">Decum {year}</span>
          <span>{data.budget ? `${formatUsd(data.spent)} of ${formatUsd(data.budget)}` : "No budget set"}</span></div>
        {bar(spent, Math.max(budget, expected, spent), "bg-amber-400", expected)}
        {data.likely_unspent !== null && toNumber(data.likely_unspent) > 0 && <div className="mt-1 text-xs text-slate-400">About {formatUsd(data.likely_unspent)} likely unspent; the line marks what the projects look like costing.</div>}
      </div>
    </button>
  );
}

export function Overview({ navigate }: { navigate: (page: PageKey) => void }) {
  const twoBudgets = useFeature("two_budgets");
  const handoff = useFeature("claude_handoff");
  const current = monthOf(new Date());
  const from = addMonths(current, -12);
  const { data, error, loading } = useData(async () => {
    const [netWorth, flow, accounts] = await Promise.all([
      api.netWorth(from, current),
      api.cashFlow(from, current),
      api.accounts(),
    ]);
    return { netWorth, flow, accounts };
  }, [from, current]);

  if (loading && !data) return <Loading when />;
  if (error) return <ErrorText>{error}</ErrorText>;
  if (!data) return null;

  const forecastLink = <button type="button" className={quiet} onClick={() => navigate("cashforecast")}>Cash forecast</button>;
  if (data.accounts.length === 0) {
    return (
      <Page title="Welcome">
        <Panel title="Get started in three steps">
          <p className="text-sm text-slate-300">Your vault is ready. Bring in your accounts to see net worth, spending, budgets and plans in one place.</p>
          <ol className="mt-4 list-decimal space-y-2 pl-5 text-sm text-slate-300">
            <li><strong className="text-fg">Import your bank data:</strong> connect SimpleFIN for automatic daily updates, or upload an OFX/QFX or CSV download from your bank.</li>
            <li><strong className="text-fg">Add manual accounts:</strong> add anything without a download (such as a 401(k), HSA, home or loan) and enter its latest balance.</li>
            <li><strong className="text-fg">Tidy up categories:</strong> open Review to categorize your main merchants and add a few rules.</li>
          </ol>
          <div className="mt-5 flex flex-wrap gap-2">
            <button className={button} onClick={() => navigate("import")}>Import data</button>
            <button className={quiet} onClick={() => navigate("accounts")}>Add an account</button>
          </div>
        </Panel>
      </Page>
    );
  }

  const latest = data.netWorth[data.netWorth.length - 1];
  const lastPartial = [...data.netWorth].reverse().find(p => p.unknown_accounts.length > 0 && p !== latest);
  const partial = lastPartial && {
    until: lastPartial.date.slice(0, 7),
    names: [...new Set(data.netWorth.flatMap(p => p === latest ? [] : p.unknown_accounts))],
  };
  const thisMonth = data.flow[data.flow.length - 1];
  const lastMonth = data.flow[data.flow.length - 2];

  return (
    <Page title="Overview" actions={<>{forecastLink}{handoff && <SaveCopy current={current} />}</>}>
      <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
        <Stat label="Net worth" value={latest?.net_worth} />
        <Stat label="Assets" value={latest?.assets} />
        <Stat label="Liabilities" value={latest?.liabilities} />
        <Stat label={`Spending last month (${lastMonth?.month ?? ""})`} value={lastMonth?.expenses} />
      </div>
      <ChangesLine navigate={navigate} />
      {twoBudgets && <TwoBudgetsStrip navigate={navigate} />}
      {latest && latest.unknown_accounts.length > 0 && (
        <p className="text-sm text-amber-200">
          No balance is known yet for: {latest.unknown_accounts.join(", ")}. Add a balance on the Accounts page to include them.
        </p>
      )}
      {partial && (
        <p className="text-sm text-amber-200">
          Until {partial.until}, the chart leaves out accounts with no known balance yet, so it reads low: {partial.names.join(", ")}.
          Past balances for investment accounts can be added on the Import page.
        </p>
      )}
      <div className="grid gap-4 xl:grid-cols-2">
        <CoveragePicture month={current} />
        <FlowPicture month={current} />
        <OwnPicture points={data.netWorth} />
        <TaxRoomPicture />
        <LumpyPicture />
        <PlanPicture />
      </div>
      {thisMonth && (
        <p className="text-sm text-slate-400">
          This month so far: income {formatUsd(thisMonth.income)}, spending {formatUsd(thisMonth.expenses)}
          {thisMonth.uncategorized_out !== "0.00" && <>, plus {formatUsd(thisMonth.uncategorized_out)} not yet categorized</>}.
        </p>
      )}
    </Page>
  );
}
