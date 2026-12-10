import { useContext, useState } from "react";
import { api } from "../api";
import type { BackupInfo, LegacyTrimCutoff, LegacyTrimOpening } from "../api";
import { LegacyTrimSelect, isLegacyTrimOpening, legacyTrimChoice } from "../legacy-trim";
import { ErrorText, Field, Loading, Page, Panel, Tabs, button, danger, input, quiet, useAction, useData, when } from "../ui";
import { FEATURES, FeaturesContext, ProfileContext } from "../features";
import { HouseholdPanel } from "./household";

const size = (bytes: number) => bytes > 1_000_000 ? `${(bytes / 1_000_000).toFixed(1)} MB` : `${Math.ceil(bytes / 1000)} KB`;
const KIND: Record<string, string> = { automatic: "On unlock", manual: "By hand", "before-passphrase-change": "Before passphrase change", "before-restore": "Before a restore", "set-aside": "Changes that couldn't be saved to the shared folder", "before-sharing": "This computer's vault before sharing" };

function Restore({ backup, onCancel }: { backup: BackupInfo; onCancel: () => void }) {
  const [passphrase, setPassphrase] = useState("");
  const [retry, setRetry] = useState<{ opening: LegacyTrimOpening; cutoffs: LegacyTrimCutoff[] } | null>(null);
  const [firstRetained, setFirstRetained] = useState("");
  const action = useAction();
  return (
    <form className="mt-2 flex flex-wrap items-end gap-2" onSubmit={async e => {
      e.preventDefault();
      if (!passphrase || action.busy || (retry && !firstRetained)) return;
      const cutoffs = retry ? [...retry.cutoffs, legacyTrimChoice(retry.opening, firstRetained)] : [];
      const status = await action.run(async () => {
        try {
          return await api.restore(backup.id, passphrase, cutoffs);
        } catch (e) {
          if (!isLegacyTrimOpening(e)) throw e;
          setRetry({ opening: e, cutoffs });
          setFirstRetained("");
        }
      });
      // Every page shows the restored data after a fresh start.
      if (status) window.location.reload();
    }}>
      <Field label="Passphrase this backup was made with"><input type="password" className={input} autoFocus value={passphrase} onChange={e => setPassphrase(e.target.value)} /></Field>
      {retry && <LegacyTrimSelect opening={retry.opening} value={firstRetained} onChange={setFirstRetained} />}
      <button className={danger} disabled={!passphrase || action.busy || (retry !== null && !firstRetained)}>Replace my data with this backup</button>
      <button type="button" className={quiet} disabled={action.busy} onClick={onCancel}>Cancel</button>
      <p className="w-full text-xs text-slate-400">Your current data is saved as a backup first, so this can be undone.</p>
      <ErrorText>{action.error}</ErrorText>
    </form>
  );
}

function ChangePassphrase() {
  const [form, setForm] = useState({ current: "", next: "", again: "" });
  const [done, setDone] = useState(false);
  const action = useAction();
  return (
    <Panel title="Change passphrase">
      <form className="flex flex-wrap items-end gap-2" onSubmit={async e => {
        e.preventDefault();
        if (form.next !== form.again) { action.setError("The new passphrases do not match."); return; }
        const ok = await action.run(() => api.changePassphrase(form.current, form.next));
        if (ok !== undefined) { setForm({ current: "", next: "", again: "" }); setDone(true); }
      }}>
        <Field label="Current passphrase"><input type="password" className={input} value={form.current} onChange={e => setForm({ ...form, current: e.target.value })} /></Field>
        <Field label="New passphrase" hint="At least 12 characters"><input type="password" className={input} value={form.next} onChange={e => setForm({ ...form, next: e.target.value })} /></Field>
        <Field label="New passphrase again"><input type="password" className={input} value={form.again} onChange={e => setForm({ ...form, again: e.target.value })} /></Field>
        <button className={button} disabled={action.busy || !form.current || !form.next}>Change passphrase</button>
      </form>
      {done && <p role="status" className="mt-2 text-emerald-300">Passphrase changed. Older backups still open with the passphrase they were made with.</p>}
      <ErrorText>{action.error}</ErrorText>
    </Panel>
  );
}

function SuggesterSettings() {
  const status = useData(() => api.suggesterStatus(), []);
  const [key, setKey] = useState("");
  const [model, setModel] = useState<string | null>(null);
  const action = useAction();
  const chosen = status.data?.providers.find(p => p.id === status.data?.provider);
  const run = async (f: () => Promise<unknown>) => { if (await action.run(f) !== undefined) { setKey(""); setModel(null); await status.reload(); } };
  return (
    <Panel title="Category suggestions">
      <p className="mb-3 text-sm text-slate-400">With an API key, Aureum asks an AI model to suggest categories for merchants it doesn't know. Only merchant names and your category names are sent; no amounts, dates or accounts. Keys are stored encrypted in your vault.</p>
      {status.data && chosen && (
        <div className="space-y-3">
          <Field label="Provider">
            <select className={input} value={status.data.provider} disabled={action.busy}
              onChange={e => void run(() => api.setSuggesterProvider(e.target.value))}>
              {status.data.providers.map(p => <option key={p.id} value={p.id}>{p.label}{p.configured ? " (key saved)" : ""}</option>)}
            </select>
          </Field>
          {chosen.configured ? (
            <div className="flex items-center gap-3">
              <span className="text-emerald-300">A {chosen.label} key is saved.</span>
              <button className={quiet} disabled={action.busy} onClick={() => void run(() => api.saveProviderKey(chosen.id, ""))}>Remove key</button>
            </div>
          ) : (
            <form className="flex flex-wrap items-end gap-2" onSubmit={e => { e.preventDefault(); void run(() => api.saveProviderKey(chosen.id, key)); }}>
              <Field label={`${chosen.label} API key`} hint={`Starts with ${chosen.key_prefix}`}><input type="password" className={input} value={key} onChange={e => setKey(e.target.value)} /></Field>
              <button className={button} disabled={action.busy || !key.trim()}>Save key</button>
            </form>
          )}
          <form className="flex flex-wrap items-end gap-2" onSubmit={e => { e.preventDefault(); void run(() => api.setProviderModel(chosen.id, model ?? "")); }}>
            <Field label="Model" hint={`Default ${chosen.default_model}, ${chosen.effort} effort. Leave empty for the default.`}>
              <input className={input} placeholder={chosen.default_model} value={model ?? chosen.model ?? ""} onChange={e => setModel(e.target.value)} />
            </Field>
            <button className={quiet} disabled={action.busy || model === null}>Save model</button>
          </form>
        </div>
      )}
      <ErrorText>{action.error || status.error}</ErrorText>
    </Panel>
  );
}

function SharedVault() {
  const status = useData(() => api.status(), []);
  const [name, setName] = useState<string | null>(null);
  const [folder, setFolder] = useState("");
  const [confirming, setConfirming] = useState(false);
  const action = useAction();
  const sharing = status.data?.sharing;
  const run = async (f: () => Promise<unknown>) => { if (await action.run(f) !== undefined) { setName(null); setConfirming(false); await status.reload(); } };
  return (
    <Panel title="Shared vault">
      <p className="mb-3 text-sm text-slate-400">
        Keep the household vault in a folder on your home network so another computer can use it too. One computer changes it at a time:
        unlocking checks it out, and locking, idling, sleep or closing Aureum save it back. The other computer can open a read-only copy meanwhile.
        Everyone uses the same passphrase.
      </p>
      {status.data?.demo ? (
        <p role="status" className="text-sm text-amber-200">Shared-vault settings belong to your own vault and can't be changed in the demo. Leave the demo to manage them.</p>
      ) : sharing && (
        <div className="space-y-3">
          <form className="flex flex-wrap items-end gap-2" onSubmit={e => { e.preventDefault(); void run(() => api.setSharingName(name ?? "")); }}>
            <Field label="Who's using Aureum on this computer" hint={`Shown to the other computer and recorded on categories you set. This computer is ${sharing.computer}.`}>
              <input className={input} value={name ?? sharing.name} onChange={e => setName(e.target.value)} />
            </Field>
            <button className={quiet} disabled={action.busy || name === null}>Save name</button>
          </form>
          {sharing.folder ? (
            <div className="text-sm">
              <p>This computer uses the shared vault in <span className="font-mono">{sharing.folder}</span>{sharing.mode === "checked-out" ? ", checked out now" : ""}.</p>
              {sharing.last_saved && <p className="text-slate-400">Last saved by {sharing.last_saved.saved_by} on {sharing.last_saved.computer}, {when(sharing.last_saved.saved)}.</p>}
              {sharing.notice && <p className="mt-1 text-amber-200">{sharing.notice}</p>}
              {sharing.stop_pending && <p className="mt-1 text-amber-200">The final shared save is pending.</p>}
              {!confirming ? (
                <button className={`${quiet} mt-2`} disabled={action.busy || sharing.mode === "read-only"} onClick={() => setConfirming(true)}>Stop sharing on this computer…</button>
              ) : (
                <div className="mt-2 flex flex-wrap items-center gap-2">
                  <span className="text-slate-300">Your changes are saved to the folder first. This computer then keeps its own copy, and the other computer carries on with the shared one.</span>
                  <button className={danger} disabled={action.busy} onClick={() => void run(() => api.stopSharing())}>{action.busy ? "Saving final copy…" : "Stop sharing"}</button>
                  <button className={quiet} disabled={action.busy} onClick={() => setConfirming(false)}>Cancel</button>
                </div>
              )}
            </div>
          ) : (
            <form className="flex flex-wrap items-end gap-2" onSubmit={e => { e.preventDefault(); void run(() => api.startSharing(folder)); }}>
              <Field label="Shared folder" hint="An empty folder both computers can open, for example \\FAMILY-PC\Aureum">
                <input className={`${input} w-80`} value={folder} onChange={e => setFolder(e.target.value)} />
              </Field>
              <button className={button} disabled={action.busy || !folder.trim()}>Move my vault to this folder</button>
            </form>
          )}
        </div>
      )}
      <ErrorText>{action.error || status.error}</ErrorText>
    </Panel>
  );
}

/** Which optional parts of the app show. Off only hides them; nothing is deleted. */
function FeatureSettings() {
  const { profile, save } = useContext(ProfileContext);
  const features = useContext(FeaturesContext);
  const action = useAction();
  const retired = profile?.retired ?? true;
  const write = (patch: { retired?: boolean; key?: string; on?: boolean }) => action.run(() => save({
    retired: patch.retired ?? retired,
    features: { ...features, ...(patch.key ? { [patch.key]: patch.on ?? false } : {}) },
  }));
  return (
    <Panel title="Features">
      <p className="mb-3 text-sm text-slate-400">Switch off what your household doesn't use. Switching off only hides those pages and buttons; nothing is deleted, and switching back on brings them back as they were.</p>
      <label className="mb-4 flex items-center gap-2 text-sm">
        <input type="checkbox" checked={retired} disabled={action.busy} onChange={e => void write({ retired: e.target.checked })} />
        Retired, or planning how to spend down savings
      </label>
      <ul className="space-y-3">
        {FEATURES.map(f => (
          <li key={f.key}>
            <label className="flex items-start gap-2">
              <input type="checkbox" className="mt-1" checked={features[f.key]} disabled={action.busy} onChange={e => void write({ key: f.key, on: e.target.checked })} />
              <span><span className="text-sm">{f.label}</span><span className="block text-xs text-slate-400">{f.about}</span></span>
            </label>
          </li>
        ))}
      </ul>
      <ErrorText>{action.error}</ErrorText>
    </Panel>
  );
}

function Backups() {
  const backups = useData(() => api.backups(), []);
  const [restoring, setRestoring] = useState<string | null>(null);
  const action = useAction();
  return (
      <Panel title="Backups" actions={
        <button className={button} disabled={action.busy} onClick={async () => { await action.run(() => api.backupNow()); await backups.reload(); }}>Back up now</button>
      }>
        <p className="mb-3 text-sm text-slate-400">
          A backup is taken each time you unlock; the last 10 are kept. Backups stay encrypted with your passphrase in{" "}
          <span className="font-mono text-slate-300">%APPDATA%\net.chuckdudley.aureum\aureum\backups</span> (Windows) or{" "}
          <span className="font-mono text-slate-300">~/Library/Application Support/net.chuckdudley.aureum/aureum/backups</span> (macOS).
          Copy that folder to an external drive periodically for an off-machine backup.
        </p>
        <ErrorText>{action.error || backups.error}</ErrorText>
        <Loading when={backups.loading && !backups.data} />
        <ul className="text-sm">
          {(backups.data ?? []).map(b => (
            <li key={b.id} className="border-b border-slate-800 py-2">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span>{b.created} <span className="ml-2 text-xs text-slate-400">{KIND[b.kind] ?? b.kind} · {size(b.bytes)}</span></span>
                {restoring !== b.id && <button className={quiet} onClick={() => setRestoring(b.id)}>Restore…</button>}
              </div>
              {restoring === b.id && <Restore backup={b} onCancel={() => setRestoring(null)} />}
            </li>
          ))}
        </ul>
      </Panel>
  );
}

export function Settings() {
  return (
    <Page title="Settings">
      <Tabs id="settings" tabs={[
        { key: "features", label: "Features", content: <FeatureSettings /> },
        { key: "household", label: "Household", content: <HouseholdPanel /> },
        { key: "backups", label: "Backups", content: <Backups /> },
        { key: "sharing", label: "Shared vault", content: <SharedVault /> },
        { key: "ai", label: "AI provider", content: <SuggesterSettings /> },
        { key: "passphrase", label: "Passphrase", content: <ChangePassphrase /> },
      ]} />
    </Page>
  );
}
