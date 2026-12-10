import { StrictMode, useEffect, useRef, useState } from "react";
import type { FormEvent } from "react";
import { createRoot } from "react-dom/client";
import { listen } from "@tauri-apps/api/event";
import "./style.css";
import { api } from "./api";
import { trackVaultActivity } from "./activity";
import { LegacyTrimSelect, isLegacyTrimOpening, legacyTrimChoice } from "./legacy-trim";
import type { LegacyTrimCutoff, LegacyTrimOpening, Profile, ProfileStatus, SessionStatus, SharingStatus } from "./api";
import { FeaturesContext, ProfileContext, featuresOf, needsFirstRun, newProfile } from "./features";
import type { Features } from "./features";
import { parseUsd } from "./money";
import { HUBS, PAGES, TOOLS, matchingPages, visiblePages } from "./nav";
import type { PageKey } from "./nav";
import { RATE_ERROR, RATE_HINT, StateSelect, rateInBps } from "./us-states";
import { Brand, CndSignature, ErrorText, Field, button, errorText, input, quiet, when } from "./ui";
import { Overview } from "./pages/overview";
import { WhatChanged } from "./pages/changes";
import { Transactions } from "./pages/transactions";
import { Review } from "./pages/review";
import { Budgets } from "./pages/budgets";
import { CashForecastPage } from "./pages/cashforecast";
import { Reports } from "./pages/reports";
import { Accounts } from "./pages/accounts";
import { Categories } from "./pages/categories";
import { Import } from "./pages/import";
import { Investments } from "./pages/investments";
import { Retirement } from "./pages/retirement";
import { Taxes } from "./pages/taxes";
import { HouseholdSummary } from "./pages/summary";
import { JanuaryReview } from "./pages/january";
import { Settings } from "./pages/settings";
import { Guide } from "./pages/guide";

const views: Record<PageKey, (p: { navigate: (page: PageKey) => void; readOnly: boolean; syncRevision: number }) => React.ReactNode> = {
  overview: Overview, cashforecast: CashForecastPage, guide: Guide, changes: WhatChanged,
  review: Review, transactions: Transactions, budgets: Budgets, january: JanuaryReview, reports: Reports,
  accounts: Accounts, categories: Categories, import: Import, investments: Investments,
  retirement: Retirement, taxes: Taxes, summary: HouseholdSummary, settings: Settings,
};
export type { PageKey } from "./nav";

const lockMessages: Record<string, string> = {
  idle: "Locked after a period of inactivity.",
  manual: "Locked.",
  "session-lock": "Locked because the computer was locked.",
  "suspend-or-resume": "Locked because the computer went to sleep.",
  "window-inactive": "Locked when the window lost focus.",
  "taken-over": "Locked because someone else took over the shared vault.",
  "passphrase-change": "The passphrase change was interrupted. Unlock with the new passphrase to finish it.",
  "stop-sharing": "Unlock to finish saving the final shared copy.",
};


function SharedFolderNote({ sharing }: { sharing: SharingStatus }) {
  if (!sharing.folder) return null;
  return (
    <div className="mt-4 rounded-lg border border-slate-700 p-3 text-sm text-slate-300">
      <p>Shared vault in <span className="font-mono">{sharing.folder}</span>.</p>
      {sharing.reachable === false && <p className="mt-1 text-amber-300">That folder can't be reached right now. Check that the other computer is on and awake.</p>}
      {sharing.holder && (
        <p className="mt-1 text-amber-200">
          {sharing.holder.name} has it open on {sharing.holder.computer} since {when(sharing.holder.since)}
          {sharing.holder_stale ? ", but that computer hasn't checked in for over 10 minutes." : "."}
        </p>
      )}
      {sharing.last_saved && <p className="mt-1 text-slate-400">Last saved by {sharing.last_saved.saved_by} on {sharing.last_saved.computer}, {when(sharing.last_saved.saved)}.</p>}
      {sharing.saving && <p className="mt-1 text-slate-400">Saving your changes to the shared folder…</p>}
      {sharing.stop_pending && <p className="mt-1 text-amber-200">{sharing.holder_stale
        ? "The final shared save is pending. Choose Take over to resume it."
        : "The final shared save is pending. Unlock or retry Stop sharing to finish it."}</p>}
      {sharing.update && <UpdateNotice />}
    </div>
  );
}

function UpdateNotice() {
  return (
    <p className="mt-2 text-accent-text">
      The shared folder reports a newer Aureum build. Install the matching build from a trusted copy of the Aureum repository.
    </p>
  );
}

function UseSharedFolder({ onDone }: { onDone: (s: SessionStatus) => void }) {
  const [open, setOpen] = useState(false);
  const [folder, setFolder] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  if (!open) return <button type="button" className="mt-6 text-sm text-slate-400 underline" onClick={() => setOpen(true)}>Use a vault in a shared folder…</button>;
  return (
    <form className="mt-6 flex flex-col gap-2 rounded-lg border border-slate-700 p-3" onSubmit={async e => {
      e.preventDefault();
      setBusy(true); setError("");
      try { onDone(await api.useSharedVault(folder)); } catch (err) { setError(errorText(err)); } finally { setBusy(false); }
    }}>
      <p className="text-sm text-slate-300">Use the household vault another computer keeps in a shared folder. Only one of you can change it at a time; the other can open a read-only copy. Any vault already on this computer is kept as a backup.</p>
      <label className="flex flex-col gap-1">
        <span className="text-sm text-slate-300">Shared folder</span>
        <input className={input} placeholder={"\\\\FAMILY-PC\\Aureum"} value={folder} onChange={e => setFolder(e.target.value)} />
      </label>
      <div className="flex gap-2">
        <button className={button} disabled={busy || !folder.trim()}>Use this folder</button>
        <button type="button" className={quiet} onClick={() => setOpen(false)}>Cancel</button>
      </div>
      <ErrorText>{error}</ErrorText>
    </form>
  );
}

type UnlockMode = "read-only" | "take-over";

export function Unlock({ status, onUnlocked }: { status: SessionStatus; onUnlocked: (s: SessionStatus) => void }) {
  const [passphrase, setPassphrase] = useState("");
  const [confirm, setConfirm] = useState("");
  const [showPassphrase, setShowPassphrase] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [retry, setRetry] = useState<{ mode?: UnlockMode; opening: LegacyTrimOpening; cutoffs: LegacyTrimCutoff[] } | null>(null);
  const [firstRetained, setFirstRetained] = useState("");
  const creating = !status.exists;
  const passphraseLength = [...passphrase].length;
  const tooShort = creating && passphraseLength > 0 && passphraseLength < 12;
  const mismatch = creating && confirm.length > 0 && passphrase !== confirm;

  const sharing = status.sharing;
  const [shown, setShown] = useState(status);
  useEffect(() => setShown(status), [status]);

  async function submit(event: Pick<FormEvent, "preventDefault">, mode = retry?.mode) {
    event.preventDefault();
    if (creating && passphrase !== confirm) {
      setError("The two passphrases do not match.");
      return;
    }
    if (retry && !firstRetained) return;
    const cutoffs = retry ? [...retry.cutoffs, legacyTrimChoice(retry.opening, firstRetained)] : [];
    setBusy(true);
    setError("");
    try {
      onUnlocked(creating ? await api.create(passphrase) : await api.unlock(passphrase, mode, cutoffs));
    } catch (e) {
      if (isLegacyTrimOpening(e)) {
        setRetry({ mode, opening: e, cutoffs });
        setFirstRetained("");
      } else {
        setError(errorText(e));
      }
      // Show who has the shared vault now.
      api.status().then(setShown).catch(() => {});
    } finally {
      setBusy(false);
      setPassphrase("");
      setConfirm("");
    }
  }

  return (
    <main className="mx-auto mt-24 max-w-md px-4">
      <h1 className="sr-only">Aureum</h1>
      <Brand large tagline="Household finances, kept on this computer" />
      <p className="mt-2 text-slate-300">
        {creating
          ? "Create a passphrase of at least 12 characters for your encrypted vault; three or four unrelated words work well. There is no way to recover it if it is lost, so keep it somewhere safe."
          : lockMessages[status.reason] ?? "Enter your passphrase to open your vault."}
      </p>
      <form onSubmit={submit} className="mt-6 flex flex-col gap-3">
        <label className="flex flex-col gap-1">
          <span className="flex items-center justify-between text-sm text-slate-300">
            <span>Passphrase</span>
            <button type="button" className="text-xs text-accent-text underline" onClick={() => setShowPassphrase(v => !v)}>
              {showPassphrase ? "Hide" : "Show"}
            </button>
          </span>
          <input className={input} type={showPassphrase ? "text" : "password"} autoFocus autoComplete="off" value={passphrase}
            onChange={e => setPassphrase(e.target.value)} />
          {creating && (
            <span className={`text-xs ${passphraseLength >= 12 ? "text-emerald-300" : tooShort ? "text-amber-300" : "text-slate-400"}`}>
              {passphraseLength >= 12 ? `${passphraseLength} characters — good length.` : `${passphraseLength} / 12 characters minimum`}
            </span>
          )}
        </label>
        {creating && (
          <label className="flex flex-col gap-1">
            <span className="text-sm text-slate-300">Repeat passphrase</span>
            <input className={input} type={showPassphrase ? "text" : "password"} autoComplete="off" value={confirm}
              onChange={e => setConfirm(e.target.value)} />
            {mismatch && <span className="text-xs text-amber-300">Passphrases do not match yet.</span>}
          </label>
        )}
        {!creating && retry && (
          <LegacyTrimSelect opening={retry.opening} value={firstRetained} onChange={setFirstRetained} />
        )}
        <button className={button} disabled={busy || !passphrase || (retry !== null && !firstRetained)}>
          {busy ? (creating ? "Creating…" : "Opening…") : creating ? "Create vault" : "Unlock"}
        </button>
        {retry && <button type="button" className={quiet} disabled={busy} onClick={() => { setRetry(null); setFirstRetained(""); setError(""); }}>Cancel cutoff review</button>}
        {!creating && !retry && shown.sharing.folder && (
          <div className="flex flex-wrap gap-2">
            <button type="button" className={quiet} disabled={busy || !passphrase} onClick={e => void submit(e, "read-only")}>Open a read-only copy</button>
            {shown.sharing.holder_stale && (
              <button type="button" className={quiet} disabled={busy || !passphrase} onClick={e => void submit(e, "take-over")}
                title={shown.sharing.stop_pending ? "Resume the final shared save" : "Their changes since their last save are kept on their computer as a backup"}>Take over</button>
            )}
          </div>
        )}
        <ErrorText>{error}</ErrorText>
      </form>
      <SharedFolderNote sharing={shown.sharing} />
      <ExploreDemo onOpened={onUnlocked} />
      {shown.sharing.notice && (
        <p className="mt-3 text-sm text-amber-200">{shown.sharing.notice}{" "}
          <button type="button" className="underline" onClick={() => api.dismissSharingNotice().then(onUnlocked).catch(() => {})}>Dismiss</button>
        </p>
      )}
      {!sharing.folder && <UseSharedFolder onDone={onUnlocked} />}
      {sharing.folder && !shown.unlocked && (
        <button type="button" className="mt-6 block text-sm text-slate-400 underline"
          onClick={() => api.stopSharing().then(onUnlocked).catch(e => setError(errorText(e)))}>
          Stop using the shared folder on this computer
        </button>
      )}
      <div className="mt-12 mb-8"><CndSignature /></div>
    </main>
  );
}

/** Opens the made-up demo household, kept apart from the owner's own vault. */
export function ExploreDemo({ onOpened }: { onOpened: (s: SessionStatus) => void }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  return (
    <div className="mt-8 border-t border-slate-700 pt-4">
      <button type="button" className={`${quiet} w-full`} disabled={busy}
        onClick={() => {
          setBusy(true);
          setError("");
          api.openDemo().then(onOpened).catch(e => setError(errorText(e))).finally(() => setBusy(false));
        }}>
        {busy ? "Building the demo household…" : "Explore the demo household"}
      </button>
      <p className="mt-2 text-sm text-slate-400">A made-up retired couple with a year of history, kept apart from your own vault. Nothing you change there is kept.</p>
      <ErrorText>{error}</ErrorText>
    </div>
  );
}

function DemoBanner({ onReset, onLeave }: { onReset: () => Promise<void>; onLeave: () => void }) {
  const [busy, setBusy] = useState(false);
  return (
    <div role="status" className="mb-4 flex flex-wrap items-center gap-x-4 gap-y-2 rounded-lg border border-sky-600 px-3 py-2 text-sm text-sky-100">
      <span className="flex-1">You're exploring the demo household. The people, accounts and amounts are made up, and changes are discarded.</span>
      <button type="button" className="underline" disabled={busy}
        onClick={() => { setBusy(true); void onReset().finally(() => setBusy(false)); }}>
        {busy ? "Starting over…" : "Reset demo"}
      </button>
      <button type="button" className="underline" disabled={busy} onClick={onLeave}>Leave demo</button>
    </div>
  );
}

export function FirstRun({ onDone, onDemo }: { onDone: (profile: ProfileStatus) => void; onDemo?: () => Promise<void> }) {
  const [retired, setRetired] = useState<boolean | null>(null);
  const [state, setState] = useState<string | null>(null);
  const [floor, setFloor] = useState("");
  const [rate, setRate] = useState("");
  const [busy, setBusy] = useState<"setup" | "demo" | null>(null);

  async function demo() {
    if (!onDemo) return;
    setBusy("demo");
    setError("");
    try { await onDemo(); }
    catch (err) { setError(errorText(err)); setBusy(null); }
  }
  const [error, setError] = useState("");

  async function finish(kind: "setup", save: () => Promise<ProfileStatus>) {
    setBusy(kind);
    setError("");
    try { onDone(await save()); }
    catch (err) { setError(errorText(err)); }
    finally { setBusy(null); }
  }

  return (
    <main className="mx-auto my-10 max-w-md px-4 md:my-16">
      <Brand large />
      <h1 className="mt-6 text-3xl font-semibold text-fg">Welcome to Aureum</h1>
      <p className="mt-2 text-slate-300">Set up Aureum for the way your household uses money today. You can change your answers in Settings.</p>
      <form className="mt-6 flex flex-col gap-4" onSubmit={async e => {
        e.preventDefault();
        if (retired === null || busy) return;
        const monthly = floor.trim() ? parseUsd(floor) : null;
        if (floor.trim() && (monthly === null || monthly.startsWith("-"))) {
          setError("Enter a monthly spending floor of zero or more.");
          return;
        }
        const override = rateInBps(rate);
        if (rate.trim() && (!state || override === null)) {
          setError(state ? RATE_ERROR : "Choose a state to use an effective rate.");
          return;
        }
        await finish("setup", () => api.finishSetup(newProfile(retired), state, override, monthly));
      }}>
        <fieldset className="flex flex-col gap-2">
          <legend className="mb-1 text-sm text-slate-300">Where are you in your retirement plans?</legend>
          <label className="flex items-center gap-2"><input type="radio" name="retired" checked={retired === true} onChange={() => setRetired(true)} /> Retired or getting close to retirement</label>
          <label className="flex items-center gap-2"><input type="radio" name="retired" checked={retired === false} onChange={() => setRetired(false)} /> Still building retirement savings</label>
        </fieldset>
        <Field label="Which state do you live in?">
          <StateSelect value={state} onChange={setState} emptyLabel="Choose a state or skip for now" />
        </Field>
        <Field label="Target monthly spending floor (optional)" hint="The minimum starting monthly spending Aureum uses when it drafts a retirement plan.">
          <input name="spending-floor" className={input} inputMode="decimal" value={floor} placeholder="4,500.00"
            onChange={e => setFloor(e.target.value)} />
        </Field>
        <Field label="Effective state tax rate % (optional)" hint={RATE_HINT}>
          <input name="state-tax-rate" className={input} inputMode="decimal" value={rate} placeholder="4.25"
            onChange={e => setRate(e.target.value)} />
        </Field>
        <button className={button} disabled={busy !== null || retired === null}>{busy === "setup" ? "Saving…" : "Start"}</button>
      </form>
      {onDemo && (
        <div className="mt-6 border-t border-slate-700 pt-4">
          <button type="button" className={`${quiet} w-full`} disabled={busy !== null} onClick={() => void demo()}>
            {busy === "demo" ? "Building the demo household…" : "Explore the demo household first"}
          </button>
          <p className="mt-2 text-sm text-slate-400">A made-up retired couple with a year of history. Your own vault stays empty and waits for you; lock the demo to come back to it.</p>
        </div>
      )}
      <ErrorText>{error}</ErrorText>
    </main>
  );
}

function QuickJump({ shown, choose, close }: { shown: PageKey[]; choose: (page: PageKey) => void; close: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const search = useRef<HTMLInputElement>(null);
  const [query, setQuery] = useState("");
  const [index, setIndex] = useState(0);
  const matches = matchingPages(shown, query);
  const selected = matches[Math.min(index, matches.length - 1)];

  useEffect(() => {
    const el = dialog.current!;
    const previous = document.activeElement;
    el.showModal();
    search.current?.focus();
    return () => {
      if (el.open) el.close();
      if (previous instanceof HTMLElement && previous.isConnected) previous.focus();
    };
  }, []);

  useEffect(() => {
    document.getElementById(`jump-${selected}`)?.scrollIntoView?.({ block: "nearest" });
  }, [selected]);

  return (
    <dialog className="quick-jump" ref={dialog} aria-labelledby="quick-jump-title"
      onCancel={e => { e.preventDefault(); close(); }}
      onKeyDown={e => { if (e.key === "Escape") { e.preventDefault(); close(); } }}>
      <div className="mb-3 flex items-center justify-between gap-4">
        <h2 id="quick-jump-title" className="font-semibold">Quick Jump</h2>
        <button type="button" className={`${quiet} text-sm`} onClick={close}>Close</button>
      </div>
      <input ref={search} className={`${input} w-full`} role="combobox" aria-label="Find a page"
        aria-expanded="true" aria-controls="quick-jump-results" aria-autocomplete="list"
        aria-activedescendant={selected ? `jump-${selected}` : undefined}
        value={query} placeholder="Search pages"
        onChange={e => { setQuery(e.target.value); setIndex(0); }}
        onKeyDown={e => {
          if (e.nativeEvent.isComposing || !selected) return;
          if (e.key === "ArrowDown" || e.key === "ArrowUp") {
            e.preventDefault();
            const step = e.key === "ArrowDown" ? 1 : -1;
            setIndex((matches.indexOf(selected) + step + matches.length) % matches.length);
          } else if (e.key === "Enter") {
            e.preventDefault();
            choose(selected);
          }
        }} />
      <ul id="quick-jump-results" className="quick-jump-results" role="listbox" aria-label="Matching pages">
        {matches.map(key => (
          <li key={key} id={`jump-${key}`} role="option" aria-selected={key === selected}
            onMouseDown={e => e.preventDefault()} onClick={() => choose(key)}>{PAGES[key].label}</li>
        ))}
      </ul>
      {matches.length === 0 && <p className="px-3 py-2 text-sm text-slate-400" role="status">No matching pages.</p>}
    </dialog>
  );
}

export function Navigation({ current, features, navigate, onLock }: {
  current: PageKey; features: Features; navigate: (page: PageKey) => void; onLock: () => void;
}) {
  const shown = visiblePages(features);
  const activeHub = HUBS.find(hub => hub.pages.includes(current))?.id;
  const [expanded, setExpanded] = useState<string[]>(() => activeHub ? [activeHub] : []);
  const [jump, setJump] = useState(false);

  useEffect(() => {
    if (activeHub) setExpanded(open => open.includes(activeHub) ? open : [...open, activeHub]);
  }, [activeHub, current]);
  useEffect(() => {
    const shortcut = (event: KeyboardEvent) => {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "k") {
        event.preventDefault();
        setJump(true);
      }
    };
    window.addEventListener("keydown", shortcut);
    return () => window.removeEventListener("keydown", shortcut);
  }, []);

  const links = (keys: PageKey[]) => keys.filter(key => shown.includes(key)).map(key => (
    <li key={key}>
      <button type="button" className="nav-page" aria-current={current === key ? "page" : undefined}
        onClick={() => navigate(key)}>{PAGES[key].label}</button>
    </li>
  ));
  return (
    <nav aria-label="Sections" className="app-nav">
      <Brand tagline="Household finances" />
      <button type="button" className="nav-jump" aria-haspopup="dialog" aria-keyshortcuts="Control+K Meta+K"
        onClick={() => setJump(true)}>
        Quick Jump <kbd>{navigator.userAgent.includes("Mac") ? "⌘ K" : "Ctrl K"}</kbd>
      </button>
      {HUBS.map(hub => {
        const items = links(hub.pages);
        if (items.length === 0) return null;
        const open = expanded.includes(hub.id);
        return (
          <section key={hub.id}>
            <button type="button" className="nav-hub" aria-expanded={open} aria-controls={`nav-${hub.id}`}
              onClick={() => setExpanded(ids => open ? ids.filter(id => id !== hub.id) : [...ids, hub.id])}>
              {hub.title}<span className="nav-chevron" aria-hidden="true" />
            </button>
            <ul id={`nav-${hub.id}`} className="nav-pages" hidden={!open}>{items}</ul>
          </section>
        );
      })}
      <section className="nav-tools" aria-labelledby="nav-tools-title">
        <h2 id="nav-tools-title" className="text-xs font-semibold text-slate-400">Setup & Tools</h2>
        <ul>{links(TOOLS)}</ul>
        <button type="button" className={`${quiet} mt-2 w-full text-sm`} onClick={onLock}>Lock</button>
        <div className="mt-4"><CndSignature /></div>
      </section>
      {jump && <QuickJump shown={shown} close={() => setJump(false)} choose={key => {
        setJump(false);
        const hub = HUBS.find(hub => hub.pages.includes(key));
        if (hub) setExpanded(ids => ids.includes(hub.id) ? ids : [...ids, hub.id]);
        navigate(key);
      }} />}
    </nav>
  );
}

function App() {
  const [status, setStatus] = useState<SessionStatus | null>(null);
  const [page, setPage] = useState<PageKey>("overview");
  const [error, setError] = useState("");
  const [profile, setProfile] = useState<ProfileStatus | null>(null);
  const [syncRevision, setSyncRevision] = useState(0);
  // Bumped each time the demo opens, so pages reload from the new vault.
  const [opened, setOpened] = useState(0);

  useEffect(() => {
    api.status().then(setStatus).catch(e => setError(errorText(e)));
    const unlisten = listen<SessionStatus>("vault-locked", event => setStatus(event.payload));
    return () => { void unlisten.then(f => f()); };
  }, []);

  const unlocked = status?.unlocked ?? false;
  const idleSeconds = status?.idle_seconds;
  const readOnly = status?.sharing.mode === "read-only";
  useEffect(() => {
    if (unlocked && idleSeconds !== undefined) return trackVaultActivity(window, idleSeconds, api.touch);
  }, [unlocked, idleSeconds]);

  // Returns are built from daily snapshots, so sync once on opening when
  // the last SimpleFIN sync is more than 12 hours old.
  useEffect(() => {
    if (!unlocked || readOnly) return;
    void (async () => {
      const s = await api.simplefinStatus();
      const age = s.last_sync_at ? Date.now() - Date.parse(s.last_sync_at) : Infinity;
      if (s.connected && age > 12 * 3600 * 1000) {
        await api.simplefinSync();
        setSyncRevision(n => n + 1);
      }
    })().catch(() => { /* the Import page shows sync errors */ });
  }, [unlocked, readOnly]);

  useEffect(() => {
    if (!unlocked) { setProfile(null); return; }
    api.profile().then(setProfile).catch(e => setError(errorText(e)));
  }, [unlocked, opened]);

  const openDemo = async () => {
    const next = await api.openDemo();
    setProfile(null);
    setPage("overview");
    setStatus(next);
    setOpened(n => n + 1);
  };

  if (error) return <main className="p-8"><ErrorText>{error}</ErrorText></main>;
  if (!status) return null;
  if (!status.unlocked) return <Unlock status={status} onUnlocked={s => { setStatus(s); setOpened(n => n + 1); }} />;
  if (!profile) return null;

  const saveProfile = async (p: Profile) => {
    await api.saveProfile(p);
    setProfile({ ...profile, profile: p });
  };
  if (needsFirstRun(profile, readOnly)) return <FirstRun onDone={p => { setProfile(p); setPage("overview"); }} onDemo={openDemo} />;

  const features = featuresOf(profile.profile);
  const shown = visiblePages(features);
  // Quick-Start links to its saved plan even when Retirement is hidden in the navigation.
  const current: PageKey = shown.includes(page) || page === "retirement" ? page : "overview";
  const View = views[current];
  return (
    <div className="flex h-screen flex-col md:flex-row">
      <Navigation current={current} features={features} navigate={setPage}
        onLock={() => void api.lock().then(setStatus).catch(e => setError(errorText(e)))} />
      <main key={`${current}-${opened}`} className="min-w-0 flex-1 overflow-y-auto px-4 pb-8 pt-4 md:px-8 md:pt-8">
        {status.demo && (
          <DemoBanner onReset={() => openDemo().catch(e => setError(errorText(e)))}
            onLeave={() => void api.lock().then(setStatus).catch(e => setError(errorText(e)))} />
        )}
        {status.sharing.update && <div className="mb-4 rounded-lg border border-accent px-3 py-2 text-sm"><UpdateNotice /></div>}
        {status.sharing.mode === "read-only" && (
          <p role="status" className="mb-4 rounded-lg border border-amber-500 px-3 py-2 text-sm text-amber-200">
            Read-only copy from {status.sharing.read_only_from}. Changes can't be saved; lock and unlock normally once the vault is free.
          </p>
        )}
        <ProfileContext.Provider value={{ profile: profile.profile, save: saveProfile }}>
          <FeaturesContext.Provider value={features}>
            <View navigate={setPage} readOnly={readOnly} syncRevision={syncRevision} />
          </FeaturesContext.Provider>
        </ProfileContext.Provider>
      </main>
    </div>
  );
}

const root = document.getElementById("root");
if (root) createRoot(root).render(<StrictMode><App /></StrictMode>);
