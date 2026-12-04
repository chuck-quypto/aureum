//! Per-account coverage of a batch, so the owner can see which accounts and
//! periods an import actually holds before relying on it.

use super::Batch;
use super::common::day_number;
use serde::Serialize;
use std::collections::HashMap;

/// Stretches with no transactions longer than this are reported as gaps.
pub const GAP_DAYS: i64 = 14;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AccountCoverage {
    pub source_account_id: String,
    pub name: String,
    pub first_date: Option<String>,
    pub last_date: Option<String>,
    pub rows: usize,
    pub gaps: Vec<Gap>,
}

/// No transactions strictly between `after` and `before`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Gap {
    pub after: String,
    pub before: String,
    pub days: i64,
}

/// One entry per account in the batch, in batch order, including accounts
/// with no rows at all.
pub fn coverage(batch: &Batch) -> Vec<AccountCoverage> {
    // One pass over the rows, keyed by account, so many accounts cost no
    // more than one.
    let mut by_account: HashMap<&str, Vec<&str>> = HashMap::new();
    for t in &batch.transactions {
        by_account
            .entry(t.source_account_id.as_str())
            .or_default()
            .push(t.date.as_str());
    }
    batch
        .accounts
        .iter()
        .map(|account| {
            let mut dates = by_account
                .get(account.source_account_id.as_str())
                .cloned()
                .unwrap_or_default();
            let rows = dates.len();
            dates.sort_unstable();
            dates.dedup();
            let gaps = dates
                .windows(2)
                .filter_map(|pair| {
                    let days = day_number(pair[1])? - day_number(pair[0])?;
                    (days > GAP_DAYS).then(|| Gap {
                        after: pair[0].to_owned(),
                        before: pair[1].to_owned(),
                        days,
                    })
                })
                .collect();
            AccountCoverage {
                source_account_id: account.source_account_id.clone(),
                name: account.name.clone(),
                first_date: dates.first().map(|d| d.to_string()),
                last_date: dates.last().map(|d| d.to_string()),
                rows,
                gaps,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingest::{AccountKind, SourceAccount, Transaction};
    use crate::money::Cents;

    fn account(id: &str) -> SourceAccount {
        SourceAccount {
            source_account_id: id.into(),
            name: id.to_uppercase(),
            institution: None,
            kind: AccountKind::Checking,
            mask: None,
        }
    }

    fn txn(account: &str, id: &str, date: &str) -> Transaction {
        Transaction {
            source_account_id: account.into(),
            source_txn_id: id.into(),
            date: date.into(),
            amount: Cents(-100),
            description: "x".into(),
            merchant: None,
            pending: false,
            category_hint: None,
            raw: serde_json::Value::Null,
        }
    }

    #[test]
    fn reports_range_rows_and_long_gaps_per_account() {
        let batch = Batch {
            source: "test".into(),
            accounts: vec![account("chk"), account("empty")],
            transactions: vec![
                txn("chk", "c", "2026-02-20"),
                txn("chk", "a", "2026-01-01"),
                txn("chk", "b", "2026-01-15"),
                txn("chk", "b2", "2026-01-15"),
            ],
            ..Default::default()
        };
        let report = coverage(&batch);
        assert_eq!(report[0].first_date.as_deref(), Some("2026-01-01"));
        assert_eq!(report[0].last_date.as_deref(), Some("2026-02-20"));
        assert_eq!(report[0].rows, 4);
        // 14 days apart is fine; 36 days is a gap.
        assert_eq!(
            report[0].gaps,
            vec![Gap {
                after: "2026-01-15".into(),
                before: "2026-02-20".into(),
                days: 36
            }]
        );
        assert_eq!(report[1].rows, 0);
        assert_eq!(report[1].first_date, None);
    }
}
