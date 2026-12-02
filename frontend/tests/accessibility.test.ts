import assert from "node:assert/strict";
import { test } from "node:test";
import { createElement, useState } from "react";
import type { ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { runnerImport } from "vite";
import type { HoldingRow, MoneyFlow, PlanYear } from "../src/api.ts";
import { commitAmount, commitMonth, commitName, commitNumber, commitOptionalAmount, commitOptionalNumber } from "../src/commit.ts";
import type { CommitResult } from "../src/commit.ts";

// Load the same TSX as the app, including in worktrees with linked node_modules.
const config = { resolve: { preserveSymlinks: true } };
const { module: ui } = await runnerImport<typeof import("../src/ui.tsx")>("./frontend/src/ui.tsx", config);
const { module: rmds } = await runnerImport<typeof import("../src/pages/rmds.tsx")>("./frontend/src/pages/rmds.tsx", config);
const { module: retirement } = await runnerImport<typeof import("../src/pages/retirement.tsx")>("./frontend/src/pages/retirement.tsx", config);
const { module: investments } = await runnerImport<typeof import("../src/pages/investments.tsx")>("./frontend/src/pages/investments.tsx", config);
const { module: pictures } = await runnerImport<typeof import("../src/pages/pictures.tsx")>("./frontend/src/pages/pictures.tsx", config);

type Handlers = {
  onChange: (event: { target: { value: string } }) => void;
  onBlur: () => void;
  onKeyDown?: (event: { key: string; nativeEvent: { isComposing: boolean }; preventDefault: () => void; target: { blur: () => void } }) => void;
};
type Step = (field: Handlers) => void;

// Drive one event per React server render, then inspect the field's actual HTML.
function renderField(useField: () => ReactElement<Handlers>, steps: Step[]) {
  function Example() {
    const field = useField();
    const [step, setStep] = useState(0);
    if (step < steps.length) {
      steps[step](field.props);
      setStep(step + 1);
    }
    return field;
  }
  return renderToStaticMarkup(createElement(Example));
}

const type = (value: string): Step => field => field.onChange({ target: { value } });
const blur: Step = field => field.onBlur();
const enter: Step = field => {
  let prevented = false;
  field.onKeyDown!({
    key: "Enter", nativeEvent: { isComposing: false }, preventDefault: () => { prevented = true; }, target: { blur: () => assert.fail("Enter moved focus") },
  });
  assert.equal(prevented, true);
};

function assertFieldError(html: string, draft: string, message: RegExp) {
  assert.ok(html.includes(`value="${draft}"`));
  assert.match(html, /aria-invalid="true"/);
  const id = /aria-describedby="([^"]+)"/.exec(html)?.[1];
  assert.ok(id);
  const description = html.split(`id="${id}"`)[1]?.split("</span>")[0];
  assert.ok(description);
  assert.match(description, message);
}

test("blur and Enter keep a rejected draft linked to its correction", () => {
  for (const submit of [blur, enter]) {
    const attempts: string[] = [];
    const html = renderField(() => ui.Commit({
      label: "Years", value: "30", onCommit: draft => {
        attempts.push(draft);
        return commitNumber(draft, 1, 60, () => assert.fail("Saved an out-of-range value"));
      },
    }), [type("80"), submit]);
    assert.deepEqual(attempts, ["80"]);
    assertFieldError(html, "80", /Enter a number from 1 to 60/);
  }
});

test("Enter accepts a correction, displays the saved value and avoids a second commit on blur", () => {
  let value = "3.00";
  const attempts: string[] = [];
  const html = renderField(() => ui.Commit({
    label: "Amount", value, onCommit: draft => {
      attempts.push(draft);
      return commitAmount(draft, amount => { value = amount; });
    },
  }), [type("oops"), blur, type("1.2"), enter, blur]);
  assert.deepEqual(attempts, ["oops", "1.2"]);
  assert.match(html, /value="1\.20"/);
  assert.doesNotMatch(html, /aria-invalid="true"|aria-describedby|Enter a dollar amount/);
});

test("only a blank clears an optional amount or rate", () => {
  const amounts: (string | null)[] = [];
  const save = (amount: string | null) => { amounts.push(amount); };
  assert.match(String(commitOptionalAmount("1.234", save)), /dollar amount/);
  assert.match(String(commitOptionalAmount("-12", save)), /zero or a positive/);
  assert.equal(commitOptionalAmount("(12)", save, true), true);
  assert.equal(commitOptionalAmount("  ", save), true);
  assert.deepEqual(amounts, ["-12.00", null]);

  const rates: (number | null)[] = [];
  for (const text of ["101", "0", " "]) commitOptionalNumber(text, 0, 100, rate => { rates.push(rate); });
  assert.deepEqual(rates, [0, null]);
});

test("names and months return a specific correction before changing a record", () => {
  const writes: string[] = [];
  const save = (value: string) => { writes.push(value); };
  assert.match(String(commitName(" ", save)), /name/);
  assert.match(String(commitMonth("2032-13", save)), /month and year/);
  assert.equal(commitName("  Example  ", save), true);
  assert.equal(commitMonth("2032-12", save), true);
  assert.deepEqual(writes, ["Example", "2032-12"]);
});

test("Enter followed by blur submits a pending save once and preserves its rejection message", async () => {
  const pending = Promise.withResolvers<void>();
  const attempts: string[] = [];
  let outcome: Promise<CommitResult> | undefined;
  const html = renderField(() => {
    const action = ui.useAction();
    return ui.Commit({
      label: "Project name", value: "First", onCommit: draft => {
        attempts.push(draft);
        outcome = action.commit(() => pending.promise);
        return outcome;
      },
    });
  }, [type("Second"), enter, blur]);
  assert.deepEqual(attempts, ["Second"]);
  assert.match(html, /value="Second"/);
  assert.match(html, /readOnly/i);
  pending.reject(new Error("A project already has that name."));
  assert.equal(await outcome, "A project already has that name.");
});

test("RMD overrides identify the field, reject malformed and negative amounts, and allow clearing", () => {
  const saves: (string | null)[] = [];
  const field = (label: string) => rmds.AmountInput({ label, value: "12.34", disabled: false, onSave: v => saves.push(v) });
  for (const label of ["Custodian's required amount for Sample IRA", "Taken from Sample IRA"]) {
    for (const invalid of ["1.234", "-2"]) {
      const html = renderField(() => field(label), [type(invalid), blur]);
      assertFieldError(html, invalid, /Sample IRA[^<]*dollar amount/i);
    }
  }
  assert.deepEqual(saves, []);
  const corrected = renderField(() => field("Taken from Sample IRA"), [type("oops"), type("$1,234.5"), blur]);
  assert.doesNotMatch(corrected, /aria-invalid="true"|aria-describedby/);
  renderField(() => field("Taken from Sample IRA"), [type(" "), blur]);
  assert.deepEqual(saves, ["1234.50", null]);
});

function disclosures(html: string) {
  return [...html.matchAll(/<details\b[^>]*>\s*<summary\b[^>]*>(.*?)<\/summary>(.*?)<\/details>/gs)]
    .map(([, summary, body]) => [summary.replace(/<[^>]+>/g, ""), body.replace(/<[^>]+>/g, " ")]);
}

test("each retirement year exposes its withdrawal, tax and Medicare breakdowns from the totals", () => {
  const year: PlanYear = {
    year: 2032, ages: [70], social_security: "0.00", other_income: "0.00", spending: "0.00", everyday: "0.00",
    decum: "0.00", projects: "0.00", irmaa: "2.34", medicare: "100.00", rmd: "0.00", conversions: "0.00",
    withdrawals: { cash: "5.00", taxable: "32.10" }, withdrawn: "37.10", federal_tax: "8.00", state_tax: "1.23",
    income_tax: "9.23", agi: "0.00", taxable_social_security: "0.00", capital_gains: "4.56", shortfall: "0.00",
    ending: {}, ending_total: "0.00", ending_total_today: "0.00", return_percent: 0,
  };
  const html = renderToStaticMarkup(createElement(retirement.Results, {
    projection: { years: [year, { ...year, year: 2033 }], starting_total: "0.00", runs_short: null, conversion_before_start: null, lifetime_tax: "0.00" },
    odds: { paths: 1, success_percent: 100, bands: [], bad_case_runs_out: null, median_lifetime_tax: "0.00", median_spending: "0.00", low_spending: "0.00", decum_bands: [] },
  }));
  for (const y of [2032, 2033]) {
    const rows = disclosures(html).filter(([summary]) => summary.includes(String(y)));
    assert.equal(rows.length, 3);
    assert.match(rows[0][0], /withdrawal/i);
    assert.match(rows[0][0], /\$37\.10/);
    assert.match(rows[0][1], /Cash\s+\$5\.00.*Taxable investments\s+\$32\.10.*gains.*\$4\.56/is);
    assert.match(rows[1][0], /tax/i);
    assert.match(rows[1][1], /Federal\s+\$8\.00.*State\s+\$1\.23/is);
    assert.match(rows[2][0], /Medicare/i);
    assert.match(rows[2][1], /Part B\s+\$100\.00.*IRMAA\s+\$2\.34/is);
  }
});

test("a holding's basis discloses its source with the symbol, year and amount", () => {
  const h: HoldingRow = {
    account_id: 1, account: "Sample", tax_treatment: "taxable", as_of: "2032-05-31", symbol: "TEST", security_id: "1",
    name: null, quantity: "1", price: null, value: "10.00", cost_basis: "8.75", gain: "1.25", basis_from: "Synthetic statement",
  };
  const cell = (holding: HoldingRow) => renderToStaticMarkup(createElement(investments.BasisCell, { h: holding, onSaved: () => {} }));
  const [[summary, body]] = disclosures(cell(h));
  for (const text of ["TEST", "2032", "$8.75"]) assert.ok(summary.includes(text));
  assert.match(body, /Synthetic statement/);
  assert.deepEqual(disclosures(cell({ ...h, basis_from: null })), []);
  assert.match(cell({ ...h, basis_from: null }), /\$8\.75/);
});

test("Show flow amounts includes every positive chart link, down to a cent, from the original decimal", () => {
  const flow: MoneyFlow = {
    month: "2032-05", sources: [{ name: "Pension", amount: "90071992547409.93" }, { name: "Interest", amount: "0.01" }],
    income: "90071992547409.94", everyday: "90071992547409.92", big_ticket: "0.03", left_over: "-0.01",
    everyday_categories: [{ name: "Housing", amount: "90071992547409.92" }, { name: "Zero", amount: "0.00" }],
    big_ticket_categories: [{ name: "Project", amount: "0.03" }],
  };
  const rows = (f: MoneyFlow) => {
    const html = renderToStaticMarkup(createElement(pictures.FlowChart, { flow: f }));
    const [[summary, table]] = [...html.matchAll(/<summary[^>]*>(Show flow amounts)<\/summary>(.*?)<\/details>/gs)].map(m => m.slice(1));
    assert.equal(summary, "Show flow amounts");
    return [...table.matchAll(/<tr\b[^>]*>(.*?)<\/tr>/gs)].map(m =>
      [...m[1].matchAll(/<td\b[^>]*>(.*?)<\/td>/gs)].map(c => c[1].replace(/<[^>]+>/g, "")),
    ).filter(cells => cells.length > 0);
  };
  assert.deepEqual(rows(flow), [
    ["Pension", "Money in", "$90,071,992,547,409.93"], ["Interest", "Money in", "$0.01"], ["From savings", "Money in", "$0.01"],
    ["Money in", "Everyday", "$90,071,992,547,409.92"], ["Everyday", "Housing", "$90,071,992,547,409.92"],
    ["Money in", "Decum", "$0.03"], ["Decum", "Project", "$0.03"],
  ]);
  assert.deepEqual(rows({ ...flow, big_ticket: "0.00", left_over: "0.02" }).at(-1), ["Money in", "Left over", "$0.02"]);
});
