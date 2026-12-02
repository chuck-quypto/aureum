use crate::{Error, Result, Vault, check_date, invalid};
use aureum_core::Cents;
use rusqlite::{OptionalExtension, params, types::Value};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TransactionFilter {
    #[serde(default)]
    pub account_id: Option<i64>,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
    /// A category id, which also matches its children.
    #[serde(default)]
    pub category_id: Option<i64>,
    #[serde(default)]
    pub uncategorized: bool,
    /// Who set the category (`category_by`), such as "suggester".
    #[serde(default)]
    pub categorized_by: Option<String>,
    /// Only transactions this size or larger, in or out.
    #[serde(default)]
    pub min_amount: Option<Cents>,
    /// Case-insensitive text in description, merchant or note.
    #[serde(default)]
    pub search: Option<String>,
    #[serde(default)]
    pub limit: Option<i64>,
    #[serde(default)]
    pub offset: Option<i64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Split {
    pub category_id: Option<i64>,
    pub amount: Cents,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SplitInput {
    pub category_id: Option<i64>,
    pub amount: Cents,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TransactionRow {
    pub id: i64,
    pub account_id: i64,
    pub account_name: String,
    pub date: String,
    /// The date budgets count it on, when a rule moves it to another month.
    pub budget_date: Option<String>,
    pub amount: Cents,
    pub description: String,
    pub merchant: Option<String>,
    pub category_id: Option<i64>,
    pub category: Option<String>,
    pub category_by: Option<String>,
    /// For a suggester's pick, how sure it was (0 to 100).
    pub confidence: Option<i64>,
    /// The rule that last set the category, kept after the owner changes it.
    pub rule_id: Option<i64>,
    pub note: Option<String>,
    pub pending: bool,
    pub source: String,
    pub source_category: Option<String>,
    pub splits: Vec<Split>,
    /// The Decum project it is assigned to, and that project's name.
    pub decum_project_id: Option<i64>,
    pub decum_project: Option<String>,
    /// The expected income payment this deposit was placed as.
    pub income_stream: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TransactionPage {
    pub rows: Vec<TransactionRow>,
    /// Matching rows across all pages.
    pub total: i64,
    /// Sum of matching amounts across all pages.
    pub sum: Cents,
}

/// Fields the owner can change. `None` leaves a field alone; for the
/// nullable fields an empty string or `clear_category` clears it.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct TransactionUpdate {
    #[serde(default)]
    pub category_id: Option<i64>,
    #[serde(default)]
    pub clear_category: bool,
    #[serde(default)]
    pub merchant: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub amount: Option<Cents>,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NewTransaction {
    pub account_id: i64,
    pub date: String,
    pub amount: Cents,
    pub description: String,
    #[serde(default)]
    pub category_id: Option<i64>,
    #[serde(default)]
    pub note: Option<String>,
}

fn where_clause(f: &TransactionFilter) -> Result<(String, Vec<Value>)> {
    let mut clauses = vec!["1 = 1".to_owned()];
    let mut values: Vec<Value> = Vec::new();
    if let Some(a) = f.account_id {
        clauses.push("t.account_id = ?".into());
        values.push(a.into());
    }
    if let Some(from) = &f.from {
        check_date(from)?;
        clauses.push("t.date >= ?".into());
        values.push(from.clone().into());
    }
    if let Some(to) = &f.to {
        check_date(to)?;
        clauses.push("t.date <= ?".into());
        values.push(to.clone().into());
    }
    if let Some(c) = f.category_id {
        clauses.push(
            "((t.category_id IN (SELECT id FROM categories WHERE id = ? OR parent_id = ?)
               AND NOT EXISTS (SELECT 1 FROM splits s WHERE s.transaction_id = t.id))
              OR EXISTS (SELECT 1 FROM splits s WHERE s.transaction_id = t.id AND s.category_id IN
                         (SELECT id FROM categories WHERE id = ? OR parent_id = ?)))"
                .into(),
        );
        values.extend([c.into(), c.into(), c.into(), c.into()]);
    }
    if f.uncategorized {
        clauses.push(
            "((t.category_id IS NULL AND NOT EXISTS (SELECT 1 FROM splits s WHERE s.transaction_id = t.id))
              OR EXISTS (SELECT 1 FROM splits s WHERE s.transaction_id = t.id AND s.category_id IS NULL))"
                .into(),
        );
    }
    if let Some(min) = f.min_amount.filter(|m| m.0 > 0) {
        clauses.push("abs(t.amount_cents) >= ?".into());
        values.push(min.0.into());
    }
    if let Some(by) = f.categorized_by.as_deref().filter(|b| !b.is_empty()) {
        clauses.push("t.category_by = ?".into());
        values.push(by.to_owned().into());
    }
    if let Some(search) = f.search.as_deref() {
        // Each word has to appear somewhere, so "SSA TREAS" finds "SSA  TREAS 310".
        for word in search.split_whitespace() {
            clauses.push(
                "(t.description LIKE ? ESCAPE '\\' OR t.merchant LIKE ? ESCAPE '\\' OR t.note LIKE ? ESCAPE '\\')"
                    .into(),
            );
            let escaped = word
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            let like = format!("%{escaped}%");
            values.extend([like.clone().into(), like.clone().into(), like.into()]);
        }
    }
    Ok((clauses.join(" AND "), values))
}

impl Vault {
    pub fn transactions(&self, filter: &TransactionFilter) -> Result<TransactionPage> {
        let (clause, values) = where_clause(filter)?;
        let (total, sum): (i64, i64) = self.conn.query_row(
            &format!(
                "SELECT count(*), COALESCE(sum(t.amount_cents), 0) FROM transactions t WHERE {clause}"
            ),
            rusqlite::params_from_iter(values.iter()),
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let limit = filter.limit.unwrap_or(200).clamp(1, 5000);
        let offset = filter.offset.unwrap_or(0).max(0);
        let mut stmt = self.conn.prepare(&format!(
            "SELECT t.id, t.account_id, a.name, t.date, t.amount_cents, t.description, t.merchant,
                    t.category_id, c.path, t.category_by, t.note, t.pending, t.source, t.source_category, t.rule_id, t.budget_date,
                    t.decum_project_id, dp.name, ist.name
             FROM transactions t
             JOIN accounts a ON a.id = t.account_id
             LEFT JOIN decum_projects dp ON dp.id = t.decum_project_id
             LEFT JOIN income_streams ist ON ist.id = t.income_stream_id
             LEFT JOIN (SELECT c.id, CASE WHEN p.name IS NULL THEN c.name ELSE p.name || ' / ' || c.name END AS path
                        FROM categories c LEFT JOIN categories p ON p.id = c.parent_id) c ON c.id = t.category_id
             WHERE {clause}
             ORDER BY t.date DESC, t.id DESC
             LIMIT {limit} OFFSET {offset}"
        ))?;
        let mut rows: Vec<TransactionRow> = stmt
            .query_map(rusqlite::params_from_iter(values.iter()), |r| {
                Ok(TransactionRow {
                    id: r.get(0)?,
                    account_id: r.get(1)?,
                    account_name: r.get(2)?,
                    date: r.get(3)?,
                    amount: Cents(r.get(4)?),
                    description: r.get(5)?,
                    merchant: r.get(6)?,
                    category_id: r.get(7)?,
                    category: r.get(8)?,
                    category_by: r.get(9)?,
                    confidence: None,
                    note: r.get(10)?,
                    pending: r.get(11)?,
                    source: r.get(12)?,
                    source_category: r.get(13)?,
                    rule_id: r.get(14)?,
                    budget_date: r.get(15)?,
                    splits: Vec::new(),
                    decum_project_id: r.get(16)?,
                    decum_project: r.get(17)?,
                    income_stream: r.get(18)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        let suggested: Vec<i64> = rows
            .iter()
            .filter(|r| r.category_by.as_deref() == Some("suggester"))
            .map(|r| r.id)
            .collect();
        if !suggested.is_empty() {
            let found = crate::suggestions::confidences(&self.conn, &suggested)?;
            for row in &mut rows {
                row.confidence = found.get(&row.id).copied();
            }
        }
        let mut split_stmt = self.conn.prepare(
            "SELECT category_id, amount_cents, note FROM splits WHERE transaction_id = ?1 ORDER BY position",
        )?;
        for row in &mut rows {
            row.splits = split_stmt
                .query_map([row.id], |r| {
                    Ok(Split {
                        category_id: r.get(0)?,
                        amount: Cents(r.get(1)?),
                        note: r.get(2)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
        }
        Ok(TransactionPage {
            rows,
            total,
            sum: Cents(sum),
        })
    }

    pub fn update_transaction(&mut self, id: i64, update: TransactionUpdate) -> Result<()> {
        let tx = self.tx()?;
        let found: Option<i64> = tx
            .query_row("SELECT id FROM transactions WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .optional()?;
        if found.is_none() {
            return Err(Error::Missing("That transaction"));
        }
        if update.clear_category {
            tx.execute(
                "UPDATE transactions SET category_id = NULL, category_by = 'user' WHERE id = ?1",
                [id],
            )?;
        } else if let Some(category) = update.category_id {
            tx.execute(
                "UPDATE transactions SET category_id = ?1, category_by = 'user' WHERE id = ?2",
                params![category, id],
            )?;
        }
        let blank_to_none = |s: String| Some(s.trim().to_owned()).filter(|s| !s.is_empty());
        if let Some(merchant) = update.merchant {
            tx.execute(
                "UPDATE transactions SET merchant = ?1 WHERE id = ?2",
                params![blank_to_none(merchant), id],
            )?;
        }
        if let Some(note) = update.note {
            tx.execute(
                "UPDATE transactions SET note = ?1 WHERE id = ?2",
                params![blank_to_none(note), id],
            )?;
        }
        if let Some(date) = update.date {
            check_date(&date)?;
            tx.execute(
                "UPDATE transactions SET date = ?1, user_edited = 1 WHERE id = ?2",
                params![date, id],
            )?;
        }
        if let Some(description) = update.description {
            let description = description.trim();
            if description.is_empty() {
                return invalid("A transaction needs a description.");
            }
            tx.execute(
                "UPDATE transactions SET description = ?1, user_edited = 1 WHERE id = ?2",
                params![description, id],
            )?;
        }
        if let Some(amount) = update.amount {
            let has_splits: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM splits WHERE transaction_id = ?1)",
                [id],
                |r| r.get(0),
            )?;
            if has_splits {
                return invalid("Remove the split before changing the amount.");
            }
            tx.execute(
                "UPDATE transactions SET amount_cents = ?1, user_edited = 1 WHERE id = ?2",
                params![amount.0, id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Adds a transaction by hand, for accounts without a feed.
    pub fn add_transaction(&mut self, new: NewTransaction) -> Result<i64> {
        check_date(&new.date)?;
        let description = new.description.trim();
        if description.is_empty() {
            return invalid("A transaction needs a description.");
        }
        self.account(new.account_id)?;
        let tx = self.tx()?;
        let next: i64 = tx.query_row(
            "SELECT COALESCE(max(id), 0) + 1 FROM transactions",
            [],
            |r| r.get(0),
        )?;
        tx.execute(
            "INSERT INTO transactions (account_id, date, amount_cents, description, category_id,
                    category_by, note, source, source_txn_id, imported_at, user_edited)
             VALUES (?1, ?2, ?3, ?4, ?5, CASE WHEN ?5 IS NULL THEN NULL ELSE 'user' END, ?6,
                     'manual', ?7, ?8, 1)",
            params![
                new.account_id,
                new.date,
                new.amount.0,
                description,
                new.category_id,
                new.note,
                format!("manual-{next}"),
                crate::now_utc()
            ],
        )?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(id)
    }

    pub fn delete_transaction(&mut self, id: i64) -> Result<()> {
        let n = self
            .conn
            .execute("DELETE FROM transactions WHERE id = ?1", [id])?;
        if n == 0 {
            return Err(Error::Missing("That transaction"));
        }
        Ok(())
    }

    /// Replaces a transaction's split. The parts must add up to the
    /// transaction amount exactly. An empty list removes the split.
    pub fn set_splits(&mut self, id: i64, parts: Vec<SplitInput>) -> Result<()> {
        let tx = self.tx()?;
        let amount: i64 = tx
            .query_row(
                "SELECT amount_cents FROM transactions WHERE id = ?1",
                [id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::Missing("That transaction"))?;
        tx.execute("DELETE FROM splits WHERE transaction_id = ?1", [id])?;
        if !parts.is_empty() {
            if parts.len() < 2 {
                return invalid("A split needs at least two parts.");
            }
            let total: i64 = parts.iter().map(|p| p.amount.0).sum();
            if total != amount {
                return invalid(format!(
                    "The parts add up to {}, but the transaction is {}.",
                    Cents(total),
                    Cents(amount)
                ));
            }
            for (position, part) in parts.iter().enumerate() {
                tx.execute(
                    "INSERT INTO splits (transaction_id, position, category_id, amount_cents, note)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        id,
                        position as i64,
                        part.category_id,
                        part.amount.0,
                        part.note
                    ],
                )?;
            }
            tx.execute(
                "UPDATE transactions SET category_by = 'user' WHERE id = ?1",
                [id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}
