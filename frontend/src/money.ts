// Display helpers. Amounts arrive from Rust as exact decimal strings.

/** "-1234.5" or "-1234.50" -> "-$1,234.50" */
export function formatUsd(amount: string | null | undefined): string {
  if (amount === null || amount === undefined || amount === "") return "—";
  const negative = amount.startsWith("-");
  const [whole, fraction = ""] = (negative ? amount.slice(1) : amount).split(".");
  const grouped = whole.replace(/\B(?=(\d{3})+(?!\d))/g, ",");
  return `${negative ? "-" : ""}$${grouped}.${(fraction + "00").slice(0, 2)}`;
}

/** Accepts what people type ("$1,234.5", "(12)", "-3") and returns Rust's decimal form, or null. */
export function parseUsd(text: string): string | null {
  let t = text.trim();
  const accounting = t.startsWith("(") && t.endsWith(")");
  const negative = accounting || t.startsWith("-");
  if (accounting) t = t.slice(1, -1).trim();
  else if (negative) t = t.slice(1).trimStart();
  t = t.replace(/^\$/, "").replace(/[,\s]/g, "");
  if (!/^(\d+(\.\d{0,2})?|\.\d{1,2})$/.test(t)) return null;
  let [whole, fraction = ""] = t.split(".");
  whole = whole.replace(/^0+(?=\d)/, "") || "0";
  const result = `${whole}.${(fraction + "00").slice(0, 2)}`;
  return negative && result !== "0.00" ? `-${result}` : result;
}

/** Chart coordinate in dollars. Charts only; never use for arithmetic shown as money. */
export function toNumber(amount: string | null | undefined): number {
  return amount ? Number(amount) : 0;
}

/** "-12.34" -> "12.34" */
export function negate(amount: string): string {
  if (amount.startsWith("-")) return amount.slice(1);
  return /^0+(\.0+)?$/.test(amount) ? amount : `-${amount}`;
}

export function isNegative(amount: string | null | undefined): boolean {
  return !!amount && amount.startsWith("-") && !/^-0+(\.0+)?$/.test(amount);
}

/** "2026-10" for a Date, in local time. */
export function monthOf(date: Date): string {
  return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, "0")}`;
}

/** Adds n months to "YYYY-MM". */
export function addMonths(month: string, n: number): string {
  const [y, m] = month.split("-").map(Number);
  const total = y * 12 + (m - 1) + n;
  return `${Math.floor(total / 12)}-${String((total % 12) + 1).padStart(2, "0")}`;
}

export function monthStart(month: string): string { return `${month}-01`; }

export function monthEnd(month: string): string {
  const [y, m] = month.split("-").map(Number);
  const days = new Date(Date.UTC(y, m, 0)).getUTCDate();
  return `${month}-${String(days).padStart(2, "0")}`;
}

export function today(): string {
  const d = new Date();
  return `${monthOf(d)}-${String(d.getDate()).padStart(2, "0")}`;
}
