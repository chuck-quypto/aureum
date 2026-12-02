import type { api, CsvMapping, ImportFile, ImportPreview, ImportRequest, ImportSummary } from "./api";

type Selection = { contents: ImportFile[] | null; trimNote?: string; error?: string };
export type ImportInputs = {
  source: ImportRequest["kind"];
  files: Selection;
  profile: Selection;
  mapping: CsvMapping;
  target: Extract<ImportRequest, { kind: "csv" }>["target"];
  ofxAccountId?: number;
  saveAs: string;
};
type ImportFeedback = { preview: { request: ImportRequest; result: ImportPreview } | null; done: ImportSummary | null; error: unknown };
type ImportForm = ImportInputs & ImportFeedback;

export const initialImport: ImportForm = {
  source: "finance_conversations", files: { contents: [] }, profile: { contents: [] },
  mapping: {
    skip_lines: 0, date_column: "Date", date_format: "mdy",
    amount: { kind: "signed", column: "Amount", negate: false }, description_column: "Description", id_column: null,
  },
  target: { name: "", kind: "checking" }, saveAs: "", preview: null, done: null, error: null,
};

export function changeImport(form: ImportForm, edit: Partial<ImportInputs>): ImportForm {
  const next = { ...form, ...edit, preview: null, done: null, error: null };
  const changedFile = next.files !== form.files || next.source !== form.source;
  if (changedFile) next.ofxAccountId = undefined;
  if (changedFile && next.target.account_id !== undefined && next.target.name) {
    next.target = { account_id: next.target.account_id };
  } else if (next.target.create_new && (changedFile || next.target.name !== form.target.name)) {
    next.target = { ...next.target, create_new: false };
  }
  return next;
}

export function finishFileRead(form: ImportForm, field: "files" | "profile", pending: Selection, result: Selection): ImportForm {
  return form[field] === pending ? changeImport(form, { [field]: result }) : form;
}

export function importRequest({ source, files, profile, mapping, target, ofxAccountId, saveAs }: ImportInputs): ImportRequest | null {
  if (!files.contents?.length) return null;
  const file = files.contents[0];
  switch (source) {
    case "finance_conversations": return { kind: source, files: files.contents };
    case "finance_transactions": return profile.contents && { kind: source, response: file, profile: profile.contents[0] ?? null };
    case "csv": return { kind: source, file, mapping, target, save_mapping_as: saveAs || null };
    case "ofx": return ofxAccountId === undefined ? { kind: source, file } : { kind: source, file, account_id: ofxAccountId };
    case "aureum": return { kind: source, file };
  }
}

export async function submitImport(form: ImportForm, mode: "preview" | "commit", ipc: Pick<typeof api, "previewImport" | "commitImport">): Promise<Partial<ImportFeedback>> {
  try {
    if (mode === "preview") {
      const request = importRequest(form);
      if (!request) return { preview: null };
      return { preview: { request, result: await ipc.previewImport(request) } };
    }
    if (!form.preview) return {};
    return { done: await ipc.commitImport(form.preview.request), preview: null };
  } catch (error) {
    return { error, preview: mode === "preview" ? null : form.preview };
  }
}

export function finishImport(form: ImportForm, started: ImportForm, feedback: Partial<ImportFeedback>): ImportForm {
  return form === started ? { ...form, ...feedback } : form;
}
