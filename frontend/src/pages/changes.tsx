import { api } from "../api";
import type { ChangeItem } from "../api";
import type { PageKey } from "../main";
import { ErrorText, Loading, Page, Panel, quiet, useAction, useData } from "../ui";

const kindLabel: Record<string, string> = {
  income: "Income", stale: "Sync", balance_jump: "Balance", unusual: "Charge", merchants: "Categories", categories: "Categories",
};
const pageLabel: Record<string, string> = {
  budgets: "Open Budgets", import: "Open Import", accounts: "Open Accounts", transactions: "Open Transactions", review: "Open Review", categories: "Open Categories",
};

function Item({ item, navigate }: { item: ChangeItem; navigate: (page: PageKey) => void }) {
  return (
    <li className="flex flex-wrap items-start justify-between gap-3 border-b border-slate-800 py-3 last:border-0">
      <div className="min-w-0 max-w-3xl">
        <div className="flex items-center gap-2">
          <span className="rounded bg-slate-800 px-1.5 py-0.5 text-xs text-slate-300">{kindLabel[item.kind] ?? item.kind}</span>
          {item.new && <span className="rounded bg-sky-900 px-1.5 py-0.5 text-xs text-sky-100">New</span>}
          <span className="font-medium">{item.title}</span>
        </div>
        <p className="mt-1 text-sm text-slate-400">{item.detail}</p>
      </div>
      <button className={`${quiet} py-1 text-sm`} onClick={() => navigate(item.page as PageKey)}>{pageLabel[item.page] ?? "Open"}</button>
    </li>
  );
}

/** The short list of things that need a look since the last visit. */
export function WhatChanged({ navigate }: { navigate: (page: PageKey) => void }) {
  const changes = useData(() => api.whatChanged(), []);
  const action = useAction();
  const w = changes.data;
  return (
    <Page title="What changed" actions={w && w.items.length > 0 && (
      <button className={quiet} disabled={action.busy} onClick={async () => { await action.run(() => api.markChangesSeen()); await changes.reload(); }}>Mark all as seen</button>
    )}>
      <ErrorText>{changes.error || action.error}</ErrorText>
      <Loading when={changes.loading && !w} />
      {w && (
        <Panel>
          <p className="mb-2 text-sm text-slate-400">
            {w.since ? `Last marked as seen on ${w.since}. ` : ""}Income that is late or different, accounts that stopped syncing, balance changes the transactions don't explain, unusual charges, and categories to deal with.
          </p>
          {w.items.length === 0 ? <p className="text-slate-300">Nothing needs a look.</p> : (
            <ul>{w.items.map(i => <Item key={`${i.kind}-${i.title}-${i.date}`} item={i} navigate={navigate} />)}</ul>
          )}
        </Panel>
      )}
    </Page>
  );
}

/** One line on the Overview pointing to the list. */
export function ChangesLine({ navigate }: { navigate: (page: PageKey) => void }) {
  const changes = useData(() => api.whatChanged(), []);
  const w = changes.data;
  if (!w || w.items.length === 0) return null;
  return (
    <button className="w-full rounded-lg border border-sky-800 bg-sky-950/40 px-4 py-2 text-left text-sm text-sky-100 hover:bg-sky-950" onClick={() => navigate("changes")}>
      {w.new_count > 0 ? `${w.new_count} new thing${w.new_count === 1 ? "" : "s"} since your last look` : `${w.items.length} thing${w.items.length === 1 ? "" : "s"} still open`}: {w.items.slice(0, 2).map(i => i.title).join("; ")}{w.items.length > 2 ? `, and ${w.items.length - 2} more` : ""}. Open What changed →
    </button>
  );
}
