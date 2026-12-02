// ChatGPT's data export puts every conversation in one conversations.json,
// often far larger than the import limit. Only conversations that hold
// Finance results are kept before the file is sent to the importer.

const MARKERS = ["query_type", "normalized_amount", "list_transactions", "get_user_profile", "account_id"];

export type Trimmed = { text: string; kept: number; total: number } | null;

/**
 * Returns the export reduced to conversations that mention Finance data, or
 * null when `text` is not a ChatGPT export (a list of conversations), in
 * which case it is sent as it is.
 */
export function trimExport(text: string): Trimmed {
  if (!text.trimStart().startsWith("[")) return null;
  let parsed: unknown;
  try { parsed = JSON.parse(text); } catch { return null; }
  if (!Array.isArray(parsed) || !parsed.every(c => c && typeof c === "object" && "mapping" in c)) return null;
  const kept = parsed.filter(c => {
    const s = JSON.stringify(c);
    return MARKERS.some(m => s.includes(m));
  });
  return { text: JSON.stringify(kept), kept: kept.length, total: parsed.length };
}
