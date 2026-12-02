import { parseUsd } from "./money.ts";

/** True accepts a draft. A message leaves it in the field for correction. */
export type CommitResult = true | string;
export type CommitReply = CommitResult | Promise<CommitResult>;
type Apply<T> = (value: T) => void | CommitReply;

export function commitName(text: string, apply: Apply<string>): CommitReply {
  const name = text.trim();
  return name ? apply(name) ?? true : "Enter a name.";
}

export function commitNumber(text: string, min: number, max: number, apply: Apply<number>): CommitReply {
  const n = Number(text);
  if (!text.trim() || !Number.isFinite(n) || n < min || n > max) return `Enter a number from ${min} to ${max}.`;
  return apply(n) ?? true;
}

export function commitOptionalNumber(text: string, min: number, max: number, apply: Apply<number | null>): CommitReply {
  return text.trim() ? commitNumber(text, min, max, apply) : apply(null) ?? true;
}

export function commitMonth(text: string, apply: Apply<string>): CommitReply {
  if (!/^\d{4}-(0[1-9]|1[0-2])$/.test(text)) return "Enter a month and year, such as 2030-01.";
  return apply(text) ?? true;
}

export function commitAmount(text: string, apply: Apply<string>, signed = false): CommitReply {
  const amount = parseUsd(text);
  if (amount === null || (!signed && amount.startsWith("-"))) {
    return signed ? "Enter a dollar amount, such as 1,234.56." : "Enter zero or a positive dollar amount, such as 1,234.56.";
  }
  return apply(amount) ?? true;
}

export function commitOptionalAmount(text: string, apply: Apply<string | null>, signed = false): CommitReply {
  return text.trim() ? commitAmount(text, apply, signed) : apply(null) ?? true;
}
