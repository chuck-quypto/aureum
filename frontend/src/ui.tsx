import { useCallback, useEffect, useId, useRef, useState } from "react";
import type { ComponentProps, ReactNode } from "react";
import type { CommitReply, CommitResult } from "./commit";
import { formatUsd, isNegative } from "./money";

export function errorText(e: unknown): string {
  return typeof e === "string" ? e : e instanceof Error ? e.message : "Something went wrong.";
}

/** Loads data with `load` whenever `deps` change; `reload` refreshes it. */
export function useData<T>(load: () => Promise<T>, deps: unknown[]) {
  const [data, setData] = useState<T | null>(null);
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(true);
  const run = useCallback(load, deps);
  const reload = useCallback(async () => {
    setLoading(true);
    try {
      setData(await run());
      setError("");
    } catch (e) {
      setError(errorText(e));
    } finally {
      setLoading(false);
    }
  }, [run]);
  useEffect(() => { void reload(); }, [reload]);
  return { data, error, loading, reload, setData };
}

/** Runs an action, tracking busy state and a readable error. */
export function useAction() {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const perform = useCallback(async <T,>(action: () => Promise<T>): Promise<T> => {
    setBusy(true);
    setError("");
    try {
      return await action();
    } catch (e) {
      setError(errorText(e));
      throw e;
    } finally {
      setBusy(false);
    }
  }, []);
  const run = useCallback(<T,>(action: () => Promise<T>) => perform(action).catch(() => undefined), [perform]);
  const commit = (action: () => Promise<unknown>): Promise<CommitResult> => perform(action).then(() => true as const, errorText);
  return { busy, error, setError, run, commit };
}

export function Page({ title, actions, children }: { title: string; actions?: ReactNode; children: ReactNode }) {
  return (
    <section aria-labelledby="page-title">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <h1 id="page-title" className="text-2xl font-semibold">{title}</h1>
        <div className="flex flex-wrap gap-2">{actions}</div>
      </div>
      <div className="mt-5 space-y-5">{children}</div>
    </section>
  );
}

export function Panel({ title, children, actions }: { title?: string; children: ReactNode; actions?: ReactNode }) {
  return (
    <div className="panel">
      {(title || actions) && (
        <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
          {title && <h2 className="text-lg font-semibold">{title}</h2>}
          <div className="flex flex-wrap gap-2">{actions}</div>
        </div>
      )}
      {children}
    </div>
  );
}

export function Money({ value, signed }: { value: string | null | undefined; signed?: boolean }) {
  const negative = isNegative(value ?? "");
  return (
    <span className={`amount ${signed ? (negative ? "text-rose-300" : "text-emerald-300") : ""}`}>
      {formatUsd(value)}
    </span>
  );
}

export function MoneyDetails({ label, value, children }: { label: string; value: string; children: ReactNode }) {
  return (
    <details>
      <summary className="cursor-pointer"><span className="sr-only">{label}, </span><Money value={value} /></summary>
      <div className="mt-1 text-left text-xs text-slate-300">{children}</div>
    </details>
  );
}

export function ErrorText({ children }: { children: ReactNode }) {
  if (!children) return null;
  return <p role="alert" className="mt-2 text-danger">{children}</p>;
}

export function Loading({ when }: { when: boolean }) {
  return when ? <p className="text-slate-400" role="status">Loading…</p> : null;
}

export function Stat({ label, value, signed }: { label: string; value: string | null | undefined; signed?: boolean }) {
  return (
    <div className="panel !p-4">
      <p className="text-sm text-slate-400">{label}</p>
      <p className="mt-1 text-2xl font-semibold"><Money value={value} signed={signed} /></p>
    </div>
  );
}

export const input = "rounded-lg border border-line-input bg-surface-sunken px-3 py-2 text-fg";
export const button = "rounded-lg border border-accent px-3 py-2 text-accent-text hover:bg-accent-soft disabled:opacity-50";
export const quiet = "rounded-lg border border-slate-600 px-3 py-2 text-slate-200 hover:bg-slate-800 disabled:opacity-50";
export const danger = "rounded-lg border border-rose-500 px-3 py-2 text-rose-200 hover:bg-rose-950 disabled:opacity-50";

export function Field({ label, children, hint }: { label: string; children: ReactNode; hint?: string }) {
  return (
    <label className="flex flex-col gap-1 text-sm">
      <span className="text-slate-300">{label}</span>
      {children}
      {hint && <span className="text-xs text-slate-400">{hint}</span>}
    </label>
  );
}

/** Categorical chart colours for the dark surface, in fixed order (validated: CVD and contrast pass). */
export const SERIES = ["#3987e5", "#d95926", "#199e70", "#c98500", "#d55181", "#008300"];

/** A small colour key beside a table row, matching its slice or bar. */
export function Swatch({ color }: { color: string }) {
  return <span aria-hidden="true" className="mr-2 inline-block size-2.5 rounded-sm align-middle" style={{ background: color }} />;
}

export const chartTooltip = {
  contentStyle: {
    background: "var(--cnd-surface-raised)",
    borderColor: "var(--cnd-line-strong)",
    borderRadius: 8,
    color: "var(--cnd-fg)",
    boxShadow: "var(--cnd-shadow-md)",
  },
  // Recharts colours each row with its series colour, or black when a series has none
  // (pies, sankey links), which is unreadable on the dark surface. Use the body text colour.
  itemStyle: { color: "var(--cnd-fg)" },
  labelStyle: { color: "var(--cnd-fg-muted)", marginBottom: 2 },
  cursor: { fill: "rgba(148, 163, 184, 0.10)", stroke: "var(--cnd-line-strong)" },
};

/** Aureum reads at most this much from one picked file, the same limit Rust applies. */
export const MAX_FILE_BYTES = 50 * 1024 * 1024;

/** Refuses a picked file over the limit before reading any of it. */
export function checkFileSize(file: File) {
  if (file.size > MAX_FILE_BYTES) throw new Error(`${file.name} is larger than 50 MB, so Aureum did not read it.`);
}

/** Reads a picked file as text. */
export async function readFile(file: File): Promise<{ name: string; text: string }> {
  checkFileSize(file);
  return { name: file.name, text: await file.text() };
}

export function FieldInput({ label, error, ...props }: ComponentProps<"input"> & { label: string; error: string }) {
  const id = useId();
  return (
    <span className="inline-flex flex-col">
      <input {...props} aria-label={label} aria-invalid={error ? true : undefined} aria-describedby={error ? id : undefined} />
      {error && <span id={id} role="alert" className="mt-1 max-w-56 text-left text-xs text-rose-300">{label}. {error}</span>}
    </span>
  );
}

/** Blur and Enter submit the draft. Only an accepted edit goes back to the saved value. */
export function Commit({ value, onCommit, label, className = `${input} w-28 py-1`, type = "text" }: {
  value: string; onCommit: (text: string) => CommitReply; label: string; className?: string; type?: string;
}) {
  const [draft, setDraft] = useState<string | null>(null);
  const [error, setError] = useState("");
  const [saving, setSaving] = useState(false);
  const commit = async () => {
    if (draft === null || saving) return;
    try {
      let result = onCommit(draft);
      if (result instanceof Promise) {
        setSaving(true);
        result = await result;
      }
      if (result === true) { setDraft(null); setError(""); }
      else setError(result);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setSaving(false);
    }
  };
  return (
    <FieldInput label={label} error={error} type={type} className={className} value={draft ?? value} readOnly={saving}
      onChange={e => setDraft(e.target.value)}
      onBlur={commit} onKeyDown={e => {
        if (e.key === "Enter" && !e.nativeEvent.isComposing) { e.preventDefault(); void commit(); }
      }} />
  );
}


export type Tab = { key: string; label: string; content: ReactNode };

function remembered(id: string): string | null {
  try { return localStorage.getItem(`aureum-tab:${id}`); } catch { return null; }
}

/**
 * Splits a long page into views, one shown at a time. The tab bar stays at
 * the top while the view scrolls, and the last view picked is remembered.
 * Pass `active` and `onChange` to switch views from the page itself.
 */
export function Tabs({ id, tabs, active, onChange, nested }: {
  id: string; tabs: Tab[]; active?: string; onChange?: (key: string) => void; nested?: boolean;
}) {
  const [own, setOwn] = useState<string | null>(() => remembered(id));
  const bar = useRef<HTMLDivElement>(null);
  const wanted = active ?? own;
  const current = tabs.find(t => t.key === wanted) ?? tabs[0];
  const pick = (key: string) => {
    setOwn(key);
    onChange?.(key);
    try { localStorage.setItem(`aureum-tab:${id}`, key); } catch { /* not kept */ }
    const top = bar.current?.getBoundingClientRect().top ?? 0;
    if (!nested && top <= 1) bar.current?.scrollIntoView({ block: "start" });
  };
  if (!current) return null;
  const look = nested
    ? "flex flex-wrap gap-1 border-b border-slate-700 pb-2"
    : "sticky top-0 z-20 -mx-4 flex gap-1 overflow-x-auto border-b border-slate-800 bg-canvas/95 px-4 py-2 backdrop-blur md:-mx-8 md:px-8";
  return (
    <div>
      <div ref={bar} role="tablist" aria-label="Views" className={look}>
        {tabs.map(t => (
          <button key={t.key} type="button" role="tab" aria-selected={t.key === current.key}
            onClick={() => pick(t.key)}
            className={`whitespace-nowrap rounded-lg px-3 py-1.5 text-sm ${t.key === current.key ? "bg-accent-soft text-accent-text" : "text-slate-300 hover:bg-slate-800"}`}>
            {t.label}
          </button>
        ))}
      </div>
      <div role="tabpanel" className={nested ? "mt-3" : "mt-5 space-y-5"}>{current.content}</div>
    </div>
  );
}

/** A UTC time from Rust shown in local time, e.g. "Nov 8, 9:14 AM". */
export function when(utc: string): string {
  const d = new Date(utc);
  return Number.isNaN(d.getTime()) ? utc : d.toLocaleString(undefined, { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });
}

/** Aureum's mark: the periodic-table cell for gold, with the CND beam. */
export function Brand({ large, tagline }: { large?: boolean; tagline?: string }) {
  return (
    <div className="brand">
      <span className={`brand-tile${large ? " large" : ""}`} aria-hidden="true">Au</span>
      <div>
        <p className={`brand-name ${large ? "text-3xl" : "text-xl"}`}>Aureum</p>
        {tagline && <p className="brand-tagline">{tagline}</p>}
      </div>
    </div>
  );
}

/** The maker's mark (CND), as on the maker's other apps. */
export function CndSignature() {
  return (
    <p className="cnd-signature">
      <img src="/brand/cnd-monogram-hybrid-transparent.png" alt="CND monogram" width={52} height={39} />
      <span>A CND app</span>
    </p>
  );
}
