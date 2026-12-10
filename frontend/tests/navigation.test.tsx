// @vitest-environment jsdom
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { act, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { ALL_ON } from "../src/features";
import { ExploreDemo, FirstRun, Navigation, Unlock, type PageKey } from "../src/main";

let container: HTMLDivElement;
let root: Root;

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  // jsdom supplies the dialog element without the browser's modal methods.
  HTMLDialogElement.prototype.showModal ??= function () { this.open = true; };
  HTMLDialogElement.prototype.close ??= function () { this.open = false; };
  container = document.body.appendChild(document.createElement("div"));
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  clearMocks();
  vi.unstubAllGlobals();
});

const button = (label: string) => [...container.querySelectorAll("button")].find(b => b.textContent?.trim() === label)!;
const click = async (element: HTMLElement) => { await act(async () => element.click()); };

function enter(element: HTMLInputElement, value: string) {
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(element, value);
    element.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

function press(target: EventTarget, key: string, modifier: KeyboardEventInit = {}) {
  act(() => target.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...modifier })));
}

test("the four hubs and utility footer expose all enabled pages once", async () => {
  await act(async () => root.render(<Navigation current="overview" features={ALL_ON} navigate={() => {}} onLock={() => {}} />));
  const hubs = ["Home", "Cash & Budget", "Retirement Plan", "Portfolio & Taxes"];
  expect(hubs.map(label => button(label).getAttribute("aria-expanded"))).toEqual(["true", "false", "false", "false"]);
  for (const label of hubs.slice(1)) await click(button(label));
  expect([...container.querySelectorAll("nav li button")].map(b => b.textContent)).toEqual([
    "Overview", "What changed", "Review", "Cash forecast", "Budgets", "Transactions", "Spending and cash flow",
    "January review", "Retirement", "Household summary", "Investments", "Accounts", "Taxes", "Import",
    "Categories and rules", "Setup guide", "Settings",
  ]);
  expect(button("Overview").getAttribute("aria-current")).toBe("page");
  expect(container.textContent).toContain("Setup & Tools");
  await click(button("Cash & Budget"));
  expect(button("Cash & Budget").getAttribute("aria-expanded")).toBe("false");
  await act(async () => root.render(<Navigation current="overview"
    features={{ ...ALL_ON, retirement: false, two_budgets: false, guide: false }} navigate={() => {}} onLock={() => {}} />));
  for (const hidden of ["January review", "Retirement Plan", "Retirement", "Household summary", "Setup guide"]) {
    expect(button(hidden)).toBeUndefined();
  }
});

test("Quick Jump finds enabled pages by keyword, handles arrow keys, and returns focus", async () => {
  function Workspace() {
    const [page, navigate] = useState<PageKey>("overview");
    return <Navigation current={page} features={{ ...ALL_ON, guide: false }} navigate={navigate} onLock={() => {}} />;
  }
  await act(async () => root.render(<Workspace />));
  const opener = container.querySelector<HTMLButtonElement>("[aria-keyshortcuts]")!;
  opener.focus();
  press(window, "k", { ctrlKey: true });
  const search = () => container.querySelector<HTMLInputElement>('[role="combobox"]')!;
  const options = () => [...container.querySelectorAll('[role="option"]')].map(o => o.textContent?.trim());
  expect(container.querySelector("dialog")?.open).toBe(true);
  expect(document.activeElement).toBe(search());
  enter(search(), "cushion");
  expect(options()).toEqual(["Cash forecast"]);
  enter(search(), "setup guide");
  expect(options()).toEqual([]);
  enter(search(), "cockpit paycheck guardrails irmaa roth");
  expect(options()).toEqual(["Retirement"]);
  enter(search(), "retirement");
  expect(options()).toContain("Household summary");
  press(search(), "ArrowDown");
  expect(container.querySelector('[aria-selected="true"]')?.textContent).toBe("Household summary");
  press(search(), "ArrowUp");
  expect(container.querySelector('[aria-selected="true"]')?.textContent).toBe("Retirement");
  press(search(), "ArrowDown");
  press(search(), "Enter");
  expect(button("Household summary").getAttribute("aria-current")).toBe("page");
  expect(button("Retirement Plan").getAttribute("aria-expanded")).toBe("true");
  expect(document.activeElement).toBe(opener);
  press(window, "k", { metaKey: true });
  expect(container.querySelector("dialog")?.open).toBe(true);
  press(search(), "Escape");
  expect(container.querySelector("dialog")?.open ?? false).toBe(false);
  expect(document.activeElement).toBe(opener);
});

test("first run offers 51 places and saves the phase, state, spending floor, and optional rate", async () => {
  const finish = vi.fn(() => ({ profile: { retired: true, features: {} }, has_data: false }));
  mockIPC((command, args) => {
    expect(command).toBe("finish_setup");
    return finish(args);
  });
  const done = vi.fn();
  await act(async () => root.render(<FirstRun onDone={done} />));
  const select = container.querySelector("select")!;
  expect(new Set([...select.options].map(o => o.value).filter(Boolean)).size).toBe(51);
  expect([...select.options].find(o => o.value === "DC")?.text).toBe("District of Columbia");
  expect([...select.options].find(o => o.value === "WY")?.text).toBe("Wyoming");
  await click(container.querySelector<HTMLInputElement>('input[type="radio"]')!);
  act(() => { select.value = "NC"; select.dispatchEvent(new Event("change", { bubbles: true })); });
  enter(container.querySelector<HTMLInputElement>('input[name="spending-floor"]')!, "$4,200.50");
  enter(container.querySelector<HTMLInputElement>('input[name="state-tax-rate"]')!, "4.25");
  await click(button("Start"));
  expect(finish).toHaveBeenCalledWith(expect.objectContaining({
    profile: expect.objectContaining({ retired: true }), state: "NC", monthlySpendingFloor: "4200.50", stateTaxOverrideBps: 425,
  }));
  expect(done).toHaveBeenCalledWith({ profile: { retired: true, features: {} }, has_data: false });
});

test("first run offers the demo without needing setup answers and stays open if it fails", async () => {
  const demo = vi.fn().mockRejectedValueOnce("The previous demo could not be cleared.").mockResolvedValueOnce(undefined);
  const done = vi.fn();
  await act(async () => root.render(<FirstRun onDone={done} onDemo={demo} />));
  const label = "Explore the demo household first";
  await click(button(label));
  expect(container.querySelector('[role="alert"]')?.textContent).toContain("could not be cleared");
  await click(button(label));
  expect(demo).toHaveBeenCalledTimes(2);
  expect(done).not.toHaveBeenCalled();
});

test("the welcome screen opens the demo household", async () => {
  const opened = { exists: false, unlocked: true, reason: "unlocked", idle_seconds: 600, demo: true };
  mockIPC(command => {
    expect(command).toBe("open_demo");
    return opened;
  });
  const onOpened = vi.fn();
  await act(async () => root.render(<ExploreDemo onOpened={onOpened} />));
  await click(button("Explore the demo household"));
  expect(onOpened).toHaveBeenCalledExactlyOnceWith(opened);
});

test("creating a vault shows passphrase length, match feedback, and a show/hide toggle", async () => {
  const status = {
    exists: false, unlocked: false, reason: "startup", idle_seconds: 1200, demo: false,
    sharing: { folder: null, computer: "test-pc", name: "Owner", mode: "local" as const, holder: null, holder_stale: false, last_saved: null, saving: false, stop_pending: false, notice: null, update: null, reachable: null, read_only_from: null },
  };
  await act(async () => root.render(<Unlock status={status} onUnlocked={() => {}} />));
  const inputs = () => [...container.querySelectorAll<HTMLInputElement>("form input")];
  expect(inputs()[0].type).toBe("password");
  expect(container.textContent).toContain("0 / 12 characters minimum");
  enter(inputs()[0], "short");
  expect(container.textContent).toContain("5 / 12 characters minimum");
  enter(inputs()[0], "correct horse battery");
  expect(container.textContent).toContain("good length");
  enter(inputs()[1], "different");
  expect(container.textContent).toContain("Passphrases do not match yet.");
  await click(button("Show"));
  expect(inputs()[0].type).toBe("text");
  expect(inputs()[1].type).toBe("text");
  await click(button("Hide"));
  expect(inputs()[0].type).toBe("password");
});
