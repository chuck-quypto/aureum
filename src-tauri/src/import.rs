//! Turns files the owner picks into a normalized batch with the core
//! parsers, then hands it to the vault importer. Files are read by the
//! frontend and arrive here as text.

use crate::vault::{CommandResult, Worker};
use aureum_core::ingest::{
    AccountKind, Batch, SourceAccount,
    csv::{CsvMapping, column_names, parse_csv},
    finance, ofx,
};
use aureum_vault::{ImportSummary, MAX_INPUT_BYTES, Vault};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const CSV_MAPPINGS: &str = "csv_mappings";

#[derive(Deserialize)]
pub struct ImportFile {
    pub name: String,
    pub text: String,
}

#[derive(Deserialize)]
pub struct CsvTarget {
    /// Import into this existing account when selected.
    #[serde(default)]
    pub account_id: Option<i64>,
    /// The entered CSV account name, retained when the owner resolves a legacy match by ID.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub kind: Option<AccountKind>,
    /// Explicitly allow a new exact-name mapping when a legacy slug is ambiguous.
    #[serde(default)]
    pub create_new: bool,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ImportRequest {
    /// One or more stored ChatGPT conversations that used @Finances.
    FinanceConversations {
        files: Vec<ImportFile>,
    },
    /// One `list_transactions` response, optionally with the profile response.
    FinanceTransactions {
        response: ImportFile,
        #[serde(default)]
        profile: Option<ImportFile>,
    },
    Csv {
        file: ImportFile,
        mapping: CsvMapping,
        target: CsvTarget,
        #[serde(default)]
        save_mapping_as: Option<String>,
    },
    Ofx {
        file: ImportFile,
    },
    /// A batch already in Aureum's normalized JSON shape.
    Aureum {
        file: ImportFile,
    },
}

impl ImportRequest {
    fn selected_csv_account(&self) -> Option<(i64, Option<&str>)> {
        match self {
            Self::Csv { target, .. } => target.account_id.map(|id| (id, target.name.as_deref())),
            _ => None,
        }
    }
}

#[derive(Serialize)]
pub struct ImportPreview {
    pub summary: ImportSummary,
    /// What the files themselves cover, before merging with the vault.
    pub batch_coverage: Vec<aureum_core::ingest::AccountCoverage>,
}

fn check_size(file: &ImportFile) -> CommandResult<()> {
    if file.text.len() > MAX_INPUT_BYTES {
        return Err(format!("{} is larger than 50 MB.", file.name));
    }
    Ok(())
}

fn file_error(e: aureum_core::ingest::ParseError) -> String {
    format!("The file could not be read: {e}.")
}
fn parse(vault: &Vault, request: &ImportRequest) -> CommandResult<Batch> {
    let today = aureum_vault::today();
    let batch = match request {
        ImportRequest::FinanceConversations { files } => {
            files.iter().try_for_each(check_size)?;
            if files.is_empty() {
                return Err("Choose at least one conversation file.".into());
            }
            let texts: Vec<&str> = files.iter().map(|f| f.text.as_str()).collect();
            let mut batch = finance::parse_conversations(&texts, &today).map_err(file_error)?;
            batch.file_name = Some(
                files
                    .iter()
                    .map(|f| f.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            );
            batch
        }
        ImportRequest::FinanceTransactions { response, profile } => {
            check_size(response)?;
            if let Some(profile) = profile {
                check_size(profile)?;
            }
            let mut batch = finance::parse_list_transactions(
                &response.text,
                profile.as_ref().map(|p| p.text.as_str()),
                &today,
            )
            .map_err(file_error)?;
            batch.file_name = Some(response.name.clone());
            batch
        }
        ImportRequest::Csv {
            file,
            mapping,
            target,
            ..
        } => {
            check_size(file)?;
            let account = match (target.account_id, &target.name) {
                (Some(id), _) => {
                    let existing = vault.account(id).map_err(|e| e.to_string())?;
                    SourceAccount {
                        source_account_id: format!("aureum-{id}"),
                        name: existing.name,
                        institution: existing.institution,
                        kind: AccountKind::parse(&existing.kind).unwrap_or(AccountKind::Other),
                        mask: existing.mask,
                    }
                }
                (None, Some(name)) if !name.trim().is_empty() => SourceAccount {
                    source_account_id: match vault.csv_source_id_for_name(name) {
                        Err(aureum_vault::Error::AmbiguousCsvName { new_source_id })
                            if target.create_new =>
                        {
                            new_source_id
                        }
                        result => result.map_err(|e| e.to_string())?,
                    },
                    name: name.trim().to_owned(),
                    institution: None,
                    kind: target.kind.unwrap_or(AccountKind::Checking),
                    mask: None,
                },
                _ => return Err("Choose an account for this file, or name a new one.".into()),
            };
            parse_csv(&file.text, mapping, &account, Some(&file.name)).map_err(file_error)?
        }
        ImportRequest::Ofx { file } => {
            check_size(file)?;
            ofx::parse_ofx(&file.text, Some(&file.name)).map_err(file_error)?
        }
        ImportRequest::Aureum { file } => {
            check_size(file)?;
            let mut batch: Batch = serde_json::from_str(&file.text)
                .map_err(|e| format!("The file is not an Aureum import: {e}."))?;
            batch.file_name.get_or_insert_with(|| file.name.clone());
            batch
        }
    };
    Ok(batch)
}

impl Worker {
    pub fn preview_import(&self, request: &ImportRequest) -> CommandResult<ImportPreview> {
        self.with_result(|v| {
            let batch = parse(v, request)?;
            let summary = v
                .import_batch(&batch, request.selected_csv_account(), false)
                .map_err(|e| e.to_string())?;
            Ok(ImportPreview {
                summary,
                batch_coverage: aureum_core::ingest::coverage(&batch),
            })
        })
    }

    pub fn commit_import(&self, request: &ImportRequest) -> CommandResult<ImportSummary> {
        self.with_result(|v| {
            let batch = parse(v, request)?;
            if let ImportRequest::Csv {
                mapping,
                save_mapping_as: Some(name),
                ..
            } = request
            {
                save_mapping(v, name, mapping)?;
            }
            v.import_batch(&batch, request.selected_csv_account(), true)
                .map_err(|e| e.to_string())
        })
    }
}

fn mappings(v: &Vault) -> CommandResult<BTreeMap<String, CsvMapping>> {
    Ok(v.meta_get(CSV_MAPPINGS)
        .map_err(|e| e.to_string())?
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default())
}

fn save_mapping(v: &mut Vault, name: &str, mapping: &CsvMapping) -> CommandResult<()> {
    let name = name.trim();
    if name.is_empty() {
        return Ok(());
    }
    let mut all = mappings(v)?;
    all.insert(name.to_owned(), mapping.clone());
    let json = serde_json::to_string(&all).map_err(|e| e.to_string())?;
    v.meta_set(CSV_MAPPINGS, &json).map_err(|e| e.to_string())
}

type State<'a> = tauri::State<'a, Worker>;

#[tauri::command]
pub async fn preview_import(
    worker: State<'_>,
    request: ImportRequest,
) -> CommandResult<ImportPreview> {
    worker.preview_import(&request)
}

#[tauri::command]
pub async fn commit_import(
    worker: State<'_>,
    request: ImportRequest,
) -> CommandResult<ImportSummary> {
    worker.commit_import(&request)
}

#[tauri::command]
pub fn import_history(worker: State<'_>) -> CommandResult<Vec<aureum_vault::ImportRecord>> {
    worker.with(|v| v.imports())
}

#[tauri::command]
pub fn coverage(worker: State<'_>) -> CommandResult<Vec<aureum_vault::AccountCoverage>> {
    worker.with(|v| v.coverage())
}

#[tauri::command]
pub async fn csv_columns(file: ImportFile, skip_lines: usize) -> CommandResult<Vec<String>> {
    check_size(&file)?;
    column_names(&file.text, skip_lines).map_err(file_error)
}

#[tauri::command]
pub fn csv_mappings(worker: State<'_>) -> CommandResult<BTreeMap<String, CsvMapping>> {
    worker.with_result(|v| mappings(v))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::SessionPolicy;
    use serde_json::json;

    #[test]
    fn finance_profile_size_is_checked_before_parsing() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        worker.create("synthetic passphrase").unwrap();
        let request = ImportRequest::FinanceTransactions {
            response: ImportFile {
                name: "response.json".into(),
                text: "{}".into(),
            },
            profile: Some(ImportFile {
                name: "profile.json".into(),
                text: " ".repeat(MAX_INPUT_BYTES + 1),
            }),
        };
        let expected = "profile.json is larger than 50 MB.";
        assert_eq!(
            worker.preview_import(&request).err().as_deref(),
            Some(expected)
        );
        assert_eq!(worker.commit_import(&request).unwrap_err(), expected);
    }

    fn csv_request(target: serde_json::Value) -> ImportRequest {
        serde_json::from_value(json!({
            "kind": "csv",
            "file": { "name": "savings.csv", "text": "Date,Description,Amount\n01/05/2026,Deposit,1.25\n" },
            "mapping": {
                "date_column": "Date", "date_format": "mdy",
                "amount": {"kind": "signed", "column": "Amount"}, "description_column": "Description"
            },
            "target": target
        })).unwrap()
    }

    fn legacy_savings(worker: &Worker, display_name: &str) -> i64 {
        worker
            .with(|v| {
                let id = v.add_account(aureum_vault::NewAccount {
                    name: display_name.into(),
                    kind: "savings".into(),
                    institution: None,
                    tax_treatment: None,
                })?;
                v.link_source("csv", "new-savings-a", id)?;
                Ok(id)
            })
            .unwrap()
    }

    fn rename(worker: &Worker, id: i64, name: &str) {
        worker
            .with(|v| {
                v.update_account(
                    id,
                    aureum_vault::AccountUpdate {
                        name: Some(name.into()),
                        ..Default::default()
                    },
                )
            })
            .unwrap();
    }

    #[test]
    fn csv_reimport_after_a_punctuation_only_rename_keeps_the_account_and_transactions() {
        for previously_imported_by_name in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
            worker.create("synthetic passphrase").unwrap();
            let id = legacy_savings(&worker, "Savings A");
            let original = csv_request(json!({"name": "Savings A", "kind": "savings"}));
            let selected = csv_request(json!({"account_id": id}));
            let first = if previously_imported_by_name {
                &original
            } else {
                &selected
            };
            assert_eq!(worker.commit_import(first).unwrap().added, 1);
            rename(&worker, id, "Savings-A");

            let before = worker.with(|v| v.accounts()).unwrap();
            assert_eq!(before.len(), 1);
            assert_eq!(before[0].transaction_count, 1);
            assert_eq!(before[0].name, "Savings-A");
            let preview = worker.preview_import(&original).unwrap().summary;
            assert!(preview.new_accounts.is_empty());
            assert_eq!((preview.added, preview.skipped), (0, 1));
            let done = worker.commit_import(&original).unwrap();
            assert_eq!(done.coverage[0].account_id, id);
            assert_eq!((done.added, done.skipped), (0, 1));
            assert_eq!(worker.with(|v| v.accounts()).unwrap(), before);
        }
    }

    #[test]
    fn ambiguous_legacy_csv_name_requires_an_account_choice() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        worker.create("synthetic passphrase").unwrap();
        // Simulate a vault already renamed before exact CSV names were recorded.
        let id = legacy_savings(&worker, "Savings-A");
        let existing = csv_request(json!({"account_id": id}));
        assert_eq!(worker.commit_import(&existing).unwrap().added, 1);
        // A later import using today's label cannot prove the original spelling.
        let current = csv_request(json!({"name": "Savings-A"}));
        assert_eq!(worker.commit_import(&current).unwrap().skipped, 1);
        let original = csv_request(json!({"name": "Savings A"}));
        let before = worker.with(|v| v.accounts()).unwrap();
        let history = worker.with(|v| v.imports()).unwrap();
        for error in [
            worker.preview_import(&original).err(),
            worker.commit_import(&original).err(),
        ] {
            let error = error.expect("an ambiguous CSV name needs a choice");
            assert!(error.contains("choose the existing account"));
            assert!(error.contains("new account"));
        }
        assert_eq!(worker.with(|v| v.accounts()).unwrap(), before);
        assert_eq!(worker.with(|v| v.imports()).unwrap(), history);
        assert_eq!(worker.commit_import(&existing).unwrap().skipped, 1);
        assert_eq!(worker.with(|v| v.accounts()).unwrap(), before);

        let separate = csv_request(json!({"name": "Savings A", "create_new": true}));
        assert_eq!(
            worker
                .preview_import(&separate)
                .unwrap()
                .summary
                .new_accounts,
            ["Savings A"]
        );
        assert_eq!(worker.with(|v| v.accounts()).unwrap(), before);
        let created = worker.commit_import(&separate).unwrap();
        assert_eq!(created.new_accounts, ["Savings A"]);
        assert_ne!(created.coverage[0].account_id, id);
        for request in [&separate, &original] {
            let again = worker.commit_import(request).unwrap();
            assert_eq!(again.coverage[0].account_id, created.coverage[0].account_id);
            assert_eq!((again.added, again.skipped), (0, 1));
        }
        let accounts = worker.with(|v| v.accounts()).unwrap();
        assert_eq!(accounts.len(), 2);
        assert!(
            accounts
                .iter()
                .all(|account| account.transaction_count == 1)
        );

        let other_spelling = csv_request(json!({"name": "Savings.A"}));
        let chosen = csv_request(json!({"account_id": id, "name": "Savings.A"}));
        assert_eq!(worker.preview_import(&chosen).unwrap().summary.skipped, 1);
        assert!(worker.preview_import(&other_spelling).is_err());
        assert_eq!(worker.with(|v| v.accounts()).unwrap(), accounts);
        assert_eq!(worker.commit_import(&chosen).unwrap().skipped, 1);
        let remembered = worker.commit_import(&other_spelling).unwrap();
        assert_eq!(remembered.coverage[0].account_id, id);
        assert_eq!((remembered.added, remembered.skipped), (0, 1));
    }

    #[test]
    fn csv_names_with_the_same_legacy_slug_keep_separate_accounts() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        worker.create("synthetic passphrase").unwrap();
        let legacy_id = legacy_savings(&worker, "Savings A");
        let request = |name: &str| csv_request(json!({"name": name, "kind": "savings"}));
        let legacy = worker.commit_import(&request("Savings A")).unwrap();
        assert!(legacy.new_accounts.is_empty());
        assert_eq!(legacy.coverage[0].account_id, legacy_id);
        for name in ["Savings-A", "Savings.A"] {
            let preview = worker.preview_import(&request(name)).unwrap();
            assert_eq!(preview.summary.new_accounts, [name]);
            let done = worker.commit_import(&request(name)).unwrap();
            assert_eq!(done.new_accounts, [name]);
            assert_eq!(done.added, 1);
        }
        for name in ["Savings A", "Savings-A", "Savings.A"] {
            let again = worker.commit_import(&request(name)).unwrap();
            assert_eq!(again.skipped, 1);
            assert_eq!(again.coverage[0].account, name);
            assert_eq!(again.coverage[0].transactions, 1);
        }
        rename(&worker, legacy_id, "Renamed savings");
        // The old slug alone cannot identify the name that first claimed it.
        assert!(
            worker
                .commit_import(&request("Savings A"))
                .unwrap_err()
                .contains("choose the existing account")
        );
        assert_eq!(
            worker.commit_import(&request("Savings-A")).unwrap().skipped,
            1
        );
        let mut existing = request("Savings A");
        if let ImportRequest::Csv { target, .. } = &mut existing {
            target.account_id = Some(legacy_id);
            target.name = None;
        }
        assert_eq!(worker.commit_import(&existing).unwrap().skipped, 1);
        assert_eq!(worker.with(|v| v.accounts()).unwrap().len(), 3);
    }

    #[test]
    fn csv_into_an_existing_account_and_mapping_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("vault"), SessionPolicy::default()).unwrap();
        worker.create("correct horse battery").unwrap();
        let id = worker
            .with(|v| {
                v.add_account(aureum_vault::NewAccount {
                    name: "Card".into(),
                    kind: "credit_card".into(),
                    institution: None,
                    tax_treatment: None,
                })
            })
            .unwrap();
        let mapping: CsvMapping = serde_json::from_value(serde_json::json!({
            "date_column": "Date",
            "date_format": "mdy",
            "amount": {"kind": "signed", "column": "Amount"},
            "description_column": "Description"
        }))
        .unwrap();
        let request = || ImportRequest::Csv {
            file: ImportFile {
                name: "card.csv".into(),
                text: "Date,Description,Amount\n01/05/2026,COFFEE,-4.50\n01/06/2026,BOOKS,-20.00\n"
                    .into(),
            },
            mapping: mapping.clone(),
            target: CsvTarget {
                account_id: Some(id),
                name: None,
                kind: None,
                create_new: false,
            },
            save_mapping_as: Some("My card".into()),
        };
        let before = worker.with(|v| v.account(id)).unwrap();
        let preview = worker.preview_import(&request()).unwrap();
        assert_eq!(preview.summary.added, 2);
        assert!(preview.summary.new_accounts.is_empty());
        assert_eq!(worker.with(|v| v.account(id)).unwrap(), before);
        let done = worker.commit_import(&request()).unwrap();
        assert_eq!(done.added, 2);
        let again = worker.commit_import(&request()).unwrap();
        assert_eq!(again.skipped, 2);
        assert_eq!(worker.with(|v| v.account(id)).unwrap().transaction_count, 2);
        let saved = worker.with_result(|v| mappings(v)).unwrap();
        assert!(saved.contains_key("My card"));
    }
}
