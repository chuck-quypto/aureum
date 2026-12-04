import type { FeatureKey, Features } from "./features";

export type PageKey = keyof typeof pages;

const pages = {
  overview: { label: "Overview", keywords: "dashboard home net worth" },
  changes: { label: "What changed", keywords: "recent activity updates" },
  review: { label: "Review", keywords: "categorize uncategorized duplicates amazon" },
  cashforecast: { label: "Cash forecast", keywords: "bills cushion upcoming deposits" },
  budgets: { label: "Budgets", keywords: "everyday decum limits set aside" },
  transactions: { label: "Transactions", keywords: "ledger purchases payments search" },
  reports: { label: "Spending and cash flow", keywords: "reports expenses income net worth" },
  january: { label: "January review", keywords: "decum annual spending plan", feature: "two_budgets" },
  retirement: { label: "Retirement", keywords: "rmd roth conversion social security pension monte carlo cockpit paycheck guardrails irmaa", feature: "retirement" },
  summary: { label: "Household summary", keywords: "retirement survivor print", feature: "retirement" },
  investments: { label: "Investments", keywords: "portfolio holdings returns cost basis allocation" },
  accounts: { label: "Accounts", keywords: "bank balances brokerage ira" },
  taxes: { label: "Taxes", keywords: "federal state estimates withholding tax packet" },
  import: { label: "Import", keywords: "upload sync simplefin csv ofx finance" },
  categories: { label: "Categories and rules", keywords: "classify merchants health" },
  guide: { label: "Setup guide", keywords: "onboarding assistance ai", feature: "guide" },
  settings: { label: "Settings", keywords: "features household effective rate backups sharing preferences" },
} satisfies Record<string, { label: string; keywords: string; feature?: FeatureKey }>;

type Page = { label: string; keywords: string; feature?: FeatureKey };
export const PAGES: Record<PageKey, Page> = pages;

export const HUBS: { id: string; title: string; pages: PageKey[] }[] = [
  { id: "home", title: "Home", pages: ["overview", "changes", "review"] },
  { id: "cash", title: "Cash & Budget", pages: ["cashforecast", "budgets", "transactions", "reports", "january"] },
  { id: "retirement", title: "Retirement Plan", pages: ["retirement", "summary"] },
  { id: "portfolio", title: "Portfolio & Taxes", pages: ["investments", "accounts", "taxes", "import"] },
];

export const TOOLS: PageKey[] = ["categories", "guide", "settings"];

export function visiblePages(features: Features): PageKey[] {
  return [...HUBS.flatMap(hub => hub.pages), ...TOOLS].filter(key => {
    const feature = PAGES[key].feature;
    return !feature || features[feature];
  });
}

export function matchingPages(shown: PageKey[], query: string): PageKey[] {
  const terms = query.trim().toLowerCase().split(/\s+/);
  return shown.filter(key => {
    const page = PAGES[key];
    const text = `${page.label.toLowerCase()} ${page.keywords}`;
    return terms.every(term => text.includes(term));
  });
}
