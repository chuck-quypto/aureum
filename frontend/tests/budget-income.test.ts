import assert from "node:assert/strict";
import { mkdtempDisposableSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createServer } from "vite";

test("Two budgets keeps future plan income when expected payments are added or removed", async t => {
  const cache = mkdtempDisposableSync(join(tmpdir(), "aureum-vite-budget-"));
  // Server-render the income tab with the data its hooks would receive from the vault.
  const startServer = createServer({
    configFile: false,
    resolve: { preserveSymlinks: true },
    cacheDir: cache.path,
    server: { middlewareMode: true, ws: false, watch: null },
    plugins: [{
      name: "synthetic-budget-data",
      enforce: "pre",
      resolveId(id) {
        if (id === "../ui" || id === "../api") return "\0fixture/" + id.slice(3);
      },
      load(id) {
        if (id === "\0fixture/ui") return `export * from "/frontend/src/ui.tsx";
          export const useData = load => ({ data: load() });
          export const Tabs = ({ tabs }) => tabs.find(t => t.key === "income").content;`;
        if (id === "\0fixture/api") return `export const reports = {};
          export const api = new Proxy({}, { get: (_, key) => () => reports[key] });`;
      },
    }],
  });
  t.after(async () => {
    try {
      await (await startServer).close();
    } finally {
      cache.remove();
    }
  });
  const server = await startServer;
  const { reports } = await server.ssrLoadModule("../api");
  const { Tiers } = await server.ssrLoadModule("/frontend/src/pages/tiers.tsx");
  const render = () => renderToStaticMarkup(createElement(Tiers, { month: "2026-11" }));
  const future = { name: "Future pension", start: "2028-04", monthly: "1234.56" };
  const inferred = { name: "Monthly deposit", account: "Checking", status: "late", last_amount: "80.00" };
  const expected = { id: 1, name: "Current payment" };
  for (const payments of [[], [expected], []]) {
    reports.incomeStreams = payments;
    reports.incomeWatch = {
      streams: payments.length ? [] : [inferred], alerts: payments.length ? 0 : 1,
      upcoming: [future], monthly_total: payments.length ? "0.00" : "80.00",
    };
    const html = render();
    assert.match(html, /Future pension in 2028-04, about .*?\$1,234\.56/);
    assert.equal(html.includes("Recurring income watch"), payments.length === 0);
    assert.equal(html.includes("Monthly deposit"), payments.length === 0);
    assert.equal(html.includes(">Late<"), payments.length === 0);
    assert.equal(html.includes("No monthly deposits found"), false);
    reports.incomeWatch.upcoming = [];
    const withoutFuture = render();
    assert.doesNotMatch(withoutFuture, /Starting later/);
    assert.equal(withoutFuture.includes("Recurring income watch"), payments.length === 0);
  }
});
