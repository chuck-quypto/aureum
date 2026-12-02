//! Older history from Empower's transaction download, merged into the
//! accounts Aureum already has.
//!
//! - Each Empower account is matched to an Aureum account by the last digits
//!   of its name; the owner can change the match or leave an account out.
//! - Into a matched account only rows from before its earliest transaction
//!   come in, minus any that look like one already there (same amount within
//!   4 days), so the overlap with SimpleFIN is not counted twice.
//! - Accounts Aureum does not have are created archived, so old spending has
//!   a home without adding closed accounts to net worth.
//! - Empower's category is kept as the bank's category, where the rules and
//!   the Review page pick it up.

use crate::{Error, Result, Vault, import::ImportSummary};
use aureum_core::ingest::empower::{EmpowerRow, parse_transactions};
use aureum_core::ingest::simplefin::guess_kind;
use aureum_core::ingest::{AccountKind, Batch, SourceAccount, Transaction};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

const SOURCE: &str = "empower";
const NEAR_DAYS: i64 = 4;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct EmpowerAccountPlan {
    pub empower_name: String,
    pub rows: i64,
    pub first: String,
    pub last: String,
    /// The suggested Aureum account; `None` means a new, archived one.
    pub account_id: Option<i64>,
    /// The kind a new account would get.
    pub kind: String,
    /// Rows that would come in with the suggested match.
    pub new_rows: i64,
    /// Investment accounts are left out by default: their trades and
    /// dividends say nothing about spending.
    pub include: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EmpowerChoice {
    pub empower_name: String,
    pub account_id: Option<i64>,
    pub include: bool,
}

/// The last run of 3 or more digits in a name, such as `9596` in
/// "360 Checking - Ending in 9596".
fn digits(name: &str) -> Option<String> {
    name.split(|c: char| !c.is_ascii_digit())
        .rfind(|run| run.len() >= 3)
        .map(str::to_owned)
}

fn same_number(a: &str, b: &str) -> bool {
    a.ends_with(b) || b.ends_with(a)
}

impl Vault {
    /// How the download would be merged, before anything is written.
    pub fn empower_history_plan(&self, text: &str) -> Result<Vec<EmpowerAccountPlan>> {
        let rows = parse_transactions(text).map_err(|e| Error::Invalid(e.to_string()))?;
        let accounts: Vec<(i64, String, String, Option<String>)> = self
            .conn
            .prepare("SELECT id, name, kind, mask FROM accounts")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut plans = Vec::new();
        for (name, list) in by_account(&rows) {
            let earlier: Option<i64> = self
                .conn
                .query_row(
                    "SELECT account_id FROM account_sources WHERE source = ?1 AND source_account_id = ?2",
                    params![SOURCE, name],
                    |r| r.get(0),
                )
                .optional()?;
            let suggested = earlier.or_else(|| {
                let number = digits(name)?;
                let found: Vec<i64> = accounts
                    .iter()
                    .filter(|(_, n, _, mask)| {
                        mask.as_deref()
                            .map(str::to_owned)
                            .or_else(|| digits(n))
                            .is_some_and(|d| same_number(&d, &number))
                    })
                    .map(|a| a.0)
                    .collect();
                (found.len() == 1).then(|| found[0])
            });
            let kind = match suggested {
                Some(id) => accounts
                    .iter()
                    .find(|a| a.0 == id)
                    .and_then(|a| AccountKind::parse(&a.2))
                    .unwrap_or(AccountKind::Other),
                None => guess_kind(name, false, false),
            };
            let new_rows = match suggested {
                Some(id) => keep(&self.conn, id, &list)?.len(),
                None => list.len(),
            } as i64;
            plans.push(EmpowerAccountPlan {
                empower_name: name.to_owned(),
                rows: list.len() as i64,
                first: list
                    .iter()
                    .map(|r| r.date.clone())
                    .min()
                    .unwrap_or_default(),
                last: list
                    .iter()
                    .map(|r| r.date.clone())
                    .max()
                    .unwrap_or_default(),
                account_id: suggested,
                kind: kind.as_str().to_owned(),
                new_rows,
                include: !kind.is_investment() && kind != AccountKind::IncomeStream,
            });
        }
        Ok(plans)
    }

    /// Merges the download using the owner's choices. Running it again with
    /// the same file adds nothing twice.
    pub fn import_empower_history(
        &mut self,
        text: &str,
        choices: &[EmpowerChoice],
    ) -> Result<ImportSummary> {
        let rows = parse_transactions(text).map_err(|e| Error::Invalid(e.to_string()))?;
        let grouped = by_account(&rows);
        let tx = self.tx()?;
        let mut batch = Batch {
            source: SOURCE.into(),
            file_name: Some("Empower history".into()),
            ..Batch::default()
        };
        for choice in choices.iter().filter(|c| c.include) {
            let Some(list) = grouped.get(choice.empower_name.as_str()) else {
                continue;
            };
            let name = choice.empower_name.as_str();
            let list = match choice.account_id {
                Some(id) => {
                    tx.execute(
                        "INSERT INTO account_sources (source, source_account_id, account_id)
                         VALUES (?1, ?2, ?3)
                         ON CONFLICT (source, source_account_id) DO UPDATE SET account_id = excluded.account_id",
                        params![SOURCE, name, id],
                    )?;
                    keep(&tx, id, list)?
                }
                None => list.clone(),
            };
            batch.accounts.push(SourceAccount {
                source_account_id: name.to_owned(),
                name: name.to_owned(),
                institution: None,
                kind: guess_kind(name, false, false),
                mask: digits(name),
            });
            let mut seen: HashMap<String, usize> = HashMap::new();
            for r in list {
                let key = format!("{}|{}|{}", r.date, r.amount.0, r.description);
                let n = seen.entry(key.clone()).or_default();
                *n += 1;
                let category = r.category.trim();
                batch.transactions.push(Transaction {
                    source_account_id: name.to_owned(),
                    source_txn_id: format!("{key}|{n}"),
                    date: r.date.clone(),
                    amount: r.amount,
                    description: r.description.clone(),
                    merchant: None,
                    pending: false,
                    category_hint: (!category.is_empty()
                        && !category.eq_ignore_ascii_case("uncategorized"))
                    .then(|| category.to_owned()),
                    raw: serde_json::Value::Null,
                });
            }
        }
        let summary = crate::import::run(&tx, &batch, None)?;
        for name in &summary.new_accounts {
            tx.execute(
                "UPDATE accounts SET archived = 1 WHERE id IN (
                    SELECT account_id FROM account_sources WHERE source = ?1 AND source_account_id = ?2)",
                params![SOURCE, name],
            )?;
        }
        tx.commit()?;
        Ok(summary)
    }
}

fn by_account(rows: &[EmpowerRow]) -> BTreeMap<&str, Vec<EmpowerRow>> {
    let mut out: BTreeMap<&str, Vec<EmpowerRow>> = BTreeMap::new();
    for r in rows {
        out.entry(r.account.trim()).or_default().push(r.clone());
    }
    out
}

/// The rows to bring into `account_id`: those before its earliest
/// transaction from another source, less any that match one already there.
fn keep(
    conn: &rusqlite::Connection,
    account_id: i64,
    rows: &[EmpowerRow],
) -> Result<Vec<EmpowerRow>> {
    let existing: Vec<(i64, String, i64)> = conn
        .prepare(
            "SELECT id, date, amount_cents FROM transactions WHERE account_id = ?1 AND source != ?2",
        )?
        .query_map(params![account_id, SOURCE], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let first = existing.iter().map(|e| e.1.as_str()).min();
    let day = crate::import::day_number;
    let mut used = HashSet::new();
    let mut out = Vec::new();
    for r in rows {
        if first.is_some_and(|f| r.date.as_str() >= f) {
            continue;
        }
        let near = existing.iter().find(|(id, date, amount)| {
            *amount == r.amount.0
                && !used.contains(id)
                && (day(date) - day(&r.date)).abs() <= NEAR_DAYS
        });
        match near {
            Some((id, _, _)) => {
                used.insert(*id);
            }
            None => out.push(r.clone()),
        }
    }
    Ok(out)
}
