import { useState } from "react";
import { api } from "../api";
import type { EditsPreview, GuideReply, GuideStep, GuideTurn } from "../api";
import { ErrorText, Page, Panel, Tabs, button, input, quiet, useAction, useData } from "../ui";
import { editsCount, editsSummary, proposalToShow } from "../edits";
import { RuleIncomeBudgetTables } from "./edits-tables";
import type { PageKey } from "../main";

const STEPS: { key: GuideStep; label: string; about: string; first: string }[] = [
  { key: "history", label: "1. History", about: "Checks which accounts have history, and where months are missing.", first: "Look at my accounts' history and tell me what is missing." },
  { key: "categories", label: "2. Categories", about: "Proposes rules for the largest uncategorized groups of transactions.", first: "Propose rules and categories for my uncategorized transactions." },
  { key: "income", label: "3. Expected income", about: "Finds pensions, Social Security, payouts and paychecks, and proposes expected payments for them.", first: "Find my regular income and propose expected payments." },
  { key: "budgets", label: "4. Budgets", about: "Proposes monthly budgets from your average spending.", first: "Propose budgets for this month." },
  { key: "plan", label: "5. First plan", about: "Explains the retirement plan Aureum drafted from your data, and what to check.", first: "Explain the draft retirement plan and what I should check." },
];

type Chat = { turns: GuideTurn[]; shown: { who: "you" | "guide"; text: string }[]; reply: GuideReply | null; applied: string };
const empty: Chat = { turns: [], shown: [], reply: null, applied: "" };

/** The changes a reply proposes, as Aureum would make them, and any it can't make. */
function Proposal({ preview }: { preview: EditsPreview }) {
  return (
    <div className="space-y-2 text-sm">
      {preview.categories.length > 0 && <ul>{preview.categories.map(c => <li key={c.path}>{c.added ? "Add category" : "Category"} {c.path}</li>)}</ul>}
      <RuleIncomeBudgetTables preview={preview} />
      {preview.problems.length > 0 && <div role="alert" className="text-rose-300"><p>These can't be made, so nothing can be applied until the guide fixes them:</p><ul className="list-disc pl-5">{preview.problems.map(p => <li key={p}>{p}</li>)}</ul></div>}
    </div>
  );
}

/** What Aureum sends for this step, read on demand. */
function WhatIsSent({ step }: { step: GuideStep }) {
  const [open, setOpen] = useState(false);
  const summary = useData(() => open ? api.guideSummary(step) : Promise.resolve(null), [open, step]);
  return (
    <details className="text-sm" onToggle={e => setOpen((e.target as HTMLDetailsElement).open)}>
      <summary className="cursor-pointer text-slate-400">What Aureum sends for this step</summary>
      <p className="mt-1 text-xs text-slate-400">This summary and your messages go to the AI provider chosen under Settings, AI provider. Long numbers are masked; your vault, passphrase and keys are never sent.</p>
      {summary.data && <pre className="mt-2 max-h-64 overflow-auto rounded bg-slate-900 p-2 text-xs">{summary.data.text}</pre>}
      <ErrorText>{summary.error}</ErrorText>
    </details>
  );
}

function StepChat({ step, chat, setChat }: { step: typeof STEPS[number]; chat: Chat; setChat: (c: Chat) => void }) {
  const action = useAction();
  const [text, setText] = useState("");
  const ask = async (message: string) => {
    const turns: GuideTurn[] = [...chat.turns, { role: "user", text: message }];
    const shown = [...chat.shown, { who: "you" as const, text: message }];
    setChat({ ...chat, shown, applied: "" });
    const reply = await action.run(() => api.guideAsk(step.key, turns));
    if (!reply) { setChat({ ...chat, applied: "" }); return; }
    setText("");
    setChat({ turns: [...turns, { role: "assistant", text: reply.raw }], shown: [...shown, { who: "guide", text: reply.message }], reply, applied: "" });
  };
  const apply = async () => {
    const previewId = chat.reply?.preview_id;
    if (!previewId) return;
    const done = await action.run(() => api.guideApply(previewId));
    if (done) setChat({ ...chat, turns: [...chat.turns, { role: "user", text: `I applied all ${editsCount(done)} changes.` }], reply: null, applied: `Applied ${editsSummary(done)}.` });
  };
  const proposed = proposalToShow(chat.reply?.preview);
  return (
    <Panel>
      <p className="text-sm text-slate-300">{step.about}</p>
      <div className="mt-3"><WhatIsSent step={step.key} /></div>
      {chat.shown.length > 0 && (
        <div className="mt-3 max-h-80 space-y-2 overflow-y-auto rounded border border-slate-800 p-3 text-sm">
          {chat.shown.map((m, i) => (
            <p key={i} className={m.who === "you" ? "text-slate-400" : "whitespace-pre-wrap text-slate-100"}><span className="font-medium">{m.who === "you" ? "You: " : "Guide: "}</span>{m.text}</p>
          ))}
          {action.busy && <p className="text-slate-400">The guide is looking…</p>}
        </div>
      )}
      {proposed && (
        <div className="mt-3 rounded border border-accent p-3">
          <p className="mb-2 text-sm font-medium">Proposed changes</p>
          <Proposal preview={proposed} />
          <div className="mt-3 flex gap-2">
            {editsCount(proposed) > 0 && <button className={button} disabled={action.busy || proposed.problems.length > 0} onClick={() => void apply()}>Apply all {editsCount(proposed)}</button>}
            <span className="self-center text-xs text-slate-400">{editsCount(proposed) > 0 ? "Or tell the guide what to change below." : "Tell the guide what to change below."}</span>
          </div>
        </div>
      )}
      {chat.applied && <p role="status" className="mt-2 text-sm text-emerald-300">{chat.applied}</p>}
      <form className="mt-3 flex flex-col gap-2" onSubmit={e => { e.preventDefault(); void ask(text.trim() || step.first); }}>
        <textarea className={`${input} min-h-16`} aria-label="Message to the guide" placeholder={chat.shown.length ? "Answer the guide, or ask for changes" : step.first} value={text} onChange={e => setText(e.target.value)} />
        <div className="flex gap-2">
          <button className={button} disabled={action.busy}>{chat.shown.length ? "Send" : "Look at my data"}</button>
          {chat.shown.length > 0 && <button type="button" className={quiet} disabled={action.busy} onClick={() => setChat(empty)}>Start this step over</button>}
        </div>
      </form>
      <ErrorText>{action.error}</ErrorText>
    </Panel>
  );
}

export function Guide({ navigate }: { navigate: (page: PageKey) => void }) {
  const status = useData(() => api.suggesterStatus(), []);
  const [chats, setChats] = useState<Record<string, Chat>>({});
  if (status.data && !status.data.configured) {
    return (
      <Page title="Setup guide">
        <Panel>
          <p className="text-sm text-slate-300">The guide uses your own AI provider account. Add an API key under Settings, AI provider, then come back.</p>
          <button className={`${button} mt-3`} onClick={() => navigate("settings")}>Open Settings</button>
        </Panel>
      </Page>
    );
  }
  return (
    <Page title="Setup guide">
      <p className="max-w-3xl text-sm text-slate-400">Five short steps. In each, the guide looks at a summary of your data, explains what it sees and proposes changes. Nothing changes until you press Apply. {status.data ? `It uses ${status.data.label}.` : ""}</p>
      <Tabs id="guide" tabs={STEPS.map(s => ({
        key: s.key, label: s.label,
        content: <StepChat step={s} chat={chats[s.key] ?? empty} setChat={c => setChats(all => ({ ...all, [s.key]: c }))} />,
      }))} />
    </Page>
  );
}
