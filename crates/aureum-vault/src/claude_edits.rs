//! Edits Claude drafts for the owner: categories to add (with a tier),
//! transactions to recategorize, and set-asides to start. The owner sees a
//! preview first; nothing changes until they apply it, and then everything
//! changes together or not at all.

use crate::virtuals::VirtualSchedule;
use crate::{Result, Vault, invalid};
use aureum_core::Cents;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ClaudeEdits {
    #[serde(default)]
    pub categories: Vec<NewCategoryEdit>,
    #[serde(default)]
    pub transactions: Vec<TransactionEdit>,
    #[serde(default)]
    pub set_asides: Vec<SetAsideEdit>,
    #[serde(default)]
    pub rules: Vec<RuleEdit>,
    #[serde(default)]
    pub expected_payments: Vec<ExpectedPaymentEdit>,
    #[serde(default)]
    pub budgets: Vec<BudgetEdit>,
}

/// A rule: bank text that contains `pattern` goes to `category`.
#[derive(Debug, Clone, Deserialize)]
pub struct RuleEdit {
    pub pattern: String,
    pub category: String,
    /// A clean merchant name to show.
    #[serde(default)]
    pub merchant: Option<String>,
}

/// An expected payment (a pension, Social Security, a payout) to watch for.
#[derive(Debug, Clone, Deserialize)]
pub struct ExpectedPaymentEdit {
    pub name: String,
    /// Text the bank description contains.
    #[serde(default)]
    pub payer: String,
    /// The account it lands in, by name; none for any.
    #[serde(default)]
    pub account: Option<String>,
    /// The account it lands in, by id. The setup guide uses this, because
    /// it only sees masked account names; it wins over `account`.
    #[serde(default)]
    pub account_id: Option<i64>,
    pub min: Cents,
    pub max: Cents,
    pub day: i64,
    #[serde(default = "three_days")]
    pub window_days: i64,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub start_month: Option<String>,
    #[serde(default)]
    pub end_month: Option<String>,
}

fn three_days() -> i64 {
    3
}

/// A monthly budget for a category in one month.
#[derive(Debug, Clone, Deserialize)]
pub struct BudgetEdit {
    pub category: String,
    pub month: String,
    pub amount: Cents,
}

/// A category by path ("Housing / Home improvement"), added when missing.
#[derive(Debug, Clone, Deserialize)]
pub struct NewCategoryEdit {
    pub path: String,
    /// `everyday` or `big_ticket`.
    #[serde(default)]
    pub tier: Option<String>,
    /// For a new top-level category; a child takes its parent's kind.
    #[serde(default)]
    pub kind: Option<String>,
}

/// One transaction, named by id, with the date and amount Claude saw so a
/// stale edit is refused.
#[derive(Debug, Clone, Deserialize)]
pub struct TransactionEdit {
    pub id: i64,
    pub date: String,
    pub amount: Cents,
    pub category: String,
    #[serde(default)]
    pub note: Option<String>,
    /// Moves this one transaction to big-ticket or everyday.
    #[serde(default)]
    pub big_ticket: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SetAsideEdit {
    pub name: String,
    pub category: String,
    /// Each month.
    pub amount: Cents,
    #[serde(default = "first_day")]
    pub day: i64,
    pub start_month: String,
    #[serde(default)]
    pub end_month: Option<String>,
}

fn first_day() -> i64 {
    1
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CategoryChange {
    pub path: String,
    pub tier: Option<String>,
    /// False when the category was already there.
    pub added: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TransactionChange {
    pub id: i64,
    pub date: String,
    pub description: String,
    pub amount: Cents,
    pub from_category: Option<String>,
    pub to_category: String,
    pub note: Option<String>,
    pub big_ticket: Option<bool>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SetAsideChange {
    pub name: String,
    pub category: String,
    pub amount: Cents,
    pub start_month: String,
    pub end_month: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct RuleChange {
    pub pattern: String,
    pub category: String,
    /// Uncategorized transactions it places now.
    pub places: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ExpectedPaymentChange {
    pub name: String,
    pub payer: String,
    pub account: Option<String>,
    pub min: Cents,
    pub max: Cents,
    pub day: i64,
    pub category: Option<String>,
    pub start_month: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct BudgetChange {
    pub category: String,
    pub month: String,
    pub amount: Cents,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct EditsPreview {
    pub categories: Vec<CategoryChange>,
    pub transactions: Vec<TransactionChange>,
    pub set_asides: Vec<SetAsideChange>,
    pub rules: Vec<RuleChange>,
    pub expected_payments: Vec<ExpectedPaymentChange>,
    pub budgets: Vec<BudgetChange>,
    /// Edits that can't be made; with any of these nothing is applied.
    pub problems: Vec<String>,
}

const SAVEPOINT: &str = "claude_edits";

/// Who drafted a set of edits, kept on what they change so the owner's own
/// later corrections stand out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditsBy {
    /// A file Claude saved to Downloads, reviewed by the owner.
    Claude,
    /// The in-app setup guide, applied by the owner.
    Guide,
}

impl EditsBy {
    fn category_by(self) -> &'static str {
        match self {
            EditsBy::Claude => "user",
            EditsBy::Guide => "guide",
        }
    }

    fn rule_origin(self) -> &'static str {
        match self {
            EditsBy::Claude => "claude",
            EditsBy::Guide => "guide",
        }
    }
}

impl Vault {
    /// What the edits would change, without changing anything.
    pub fn preview_claude_edits(&mut self, edits: &ClaudeEdits) -> Result<EditsPreview> {
        self.preview_edits_by(edits, EditsBy::Claude)
    }

    pub fn apply_claude_edits(&mut self, edits: &ClaudeEdits) -> Result<EditsPreview> {
        self.apply_edits_by(edits, EditsBy::Claude)
    }

    /// What the edits would change, recorded as made by `by`.
    pub fn preview_edits_by(&mut self, edits: &ClaudeEdits, by: EditsBy) -> Result<EditsPreview> {
        self.conn.execute_batch(&format!("SAVEPOINT {SAVEPOINT}"))?;
        let preview = self.run_edits(edits, by);
        self.conn
            .execute_batch(&format!("ROLLBACK TO {SAVEPOINT}; RELEASE {SAVEPOINT}"))?;
        preview
    }

    /// Makes every edit, or none when any can't be made.
    pub fn apply_edits_by(&mut self, edits: &ClaudeEdits, by: EditsBy) -> Result<EditsPreview> {
        self.conn.execute_batch(&format!("SAVEPOINT {SAVEPOINT}"))?;
        let done = self
            .run_edits(edits, by)
            .and_then(|p| match p.problems.first() {
                None => Ok(p),
                Some(first) => invalid(format!(
                    "Nothing was changed: {first}{}",
                    match p.problems.len() {
                        1 => String::new(),
                        n => format!(" (and {} more)", n - 1),
                    }
                )),
            });
        let end = if done.is_ok() {
            format!("RELEASE {SAVEPOINT}")
        } else {
            format!("ROLLBACK TO {SAVEPOINT}; RELEASE {SAVEPOINT}")
        };
        self.conn.execute_batch(&end)?;
        done
    }

    fn category_by_path(&self, path: &str) -> Result<Option<(i64, String)>> {
        Ok(self
            .categories()?
            .into_iter()
            .find(|c| c.path.eq_ignore_ascii_case(path.trim()))
            .map(|c| (c.id, c.path)))
    }

    fn run_edits(&mut self, edits: &ClaudeEdits, by: EditsBy) -> Result<EditsPreview> {
        let mut out = EditsPreview::default();
        for c in &edits.categories {
            match self.add_category_edit(c) {
                Ok(change) => out.categories.push(change),
                Err(e) => out.problems.push(format!("Category {:?}: {e}", c.path)),
            }
        }
        for t in &edits.transactions {
            match self.transaction_edit(t, by) {
                Ok(change) => out.transactions.push(change),
                Err(e) => out.problems.push(format!("Transaction {}: {e}", t.id)),
            }
        }
        for s in &edits.set_asides {
            match self.set_aside_edit(s) {
                Ok(change) => out.set_asides.push(change),
                Err(e) => out.problems.push(format!("Set-aside {:?}: {e}", s.name)),
            }
        }
        let mut rule_ids = Vec::new();
        for r in &edits.rules {
            match self.rule_edit(r, by) {
                Ok((id, change)) => {
                    rule_ids.push(id);
                    out.rules.push(change);
                }
                Err(e) => out.problems.push(format!("Rule {:?}: {e}", r.pattern)),
            }
        }
        if !rule_ids.is_empty() {
            let placed = self.place_uncategorized(&rule_ids)?;
            for (id, change) in rule_ids.iter().zip(out.rules.iter_mut()) {
                change.places = placed.iter().filter(|m| m.rule_id == *id).count();
            }
        }
        for p in &edits.expected_payments {
            match self.expected_payment_edit(p) {
                Ok(change) => out.expected_payments.push(change),
                Err(e) => out
                    .problems
                    .push(format!("Expected payment {:?}: {e}", p.name)),
            }
        }
        for b in &edits.budgets {
            match self.budget_edit(b) {
                Ok(change) => out.budgets.push(change),
                Err(e) => out
                    .problems
                    .push(format!("Budget for {:?}: {e}", b.category)),
            }
        }
        Ok(out)
    }

    fn rule_edit(&mut self, r: &RuleEdit, by: EditsBy) -> Result<(i64, RuleChange)> {
        let (category_id, category) = self.category_by_path(&r.category)?.ok_or_else(|| {
            crate::Error::Invalid(format!("there is no {:?} category.", r.category))
        })?;
        let id = self.save_rule(crate::Rule {
            id: 0,
            priority: crate::review::OWNER_PRIORITY,
            field: "description".into(),
            pattern: r.pattern.clone(),
            account_id: None,
            category_id: Some(category_id),
            merchant: r.merchant.clone(),
            month_day: None,
        })?;
        self.conn.execute(
            "UPDATE rules SET origin = ?1 WHERE id = ?2",
            params![by.rule_origin(), id],
        )?;
        Ok((
            id,
            RuleChange {
                pattern: r.pattern.trim().to_owned(),
                category,
                places: 0,
            },
        ))
    }

    fn expected_payment_edit(&mut self, p: &ExpectedPaymentEdit) -> Result<ExpectedPaymentChange> {
        let account = match (p.account_id, &p.account) {
            (Some(id), _) => Some(
                self.accounts()?
                    .into_iter()
                    .find(|a| a.id == id)
                    .ok_or_else(|| {
                        crate::Error::Invalid(format!("there is no account with id {id}."))
                    })?,
            ),
            (None, None) => None,
            (None, Some(name)) => Some(
                self.accounts()?
                    .into_iter()
                    .find(|a| a.name.eq_ignore_ascii_case(name.trim()))
                    .ok_or_else(|| {
                        crate::Error::Invalid(format!("there is no {name:?} account."))
                    })?,
            ),
        };
        let category =
            match &p.category {
                None => None,
                Some(path) => Some(self.category_by_path(path)?.ok_or_else(|| {
                    crate::Error::Invalid(format!("there is no {path:?} category."))
                })?),
            };
        self.save_income_stream(crate::IncomeStream {
            id: 0,
            name: p.name.clone(),
            account_id: account.as_ref().map(|a| a.id),
            account: None,
            payer: p.payer.clone(),
            min: p.min,
            max: p.max,
            day: p.day,
            biweekly_anchor: None,
            window_days: p.window_days,
            category_id: category.as_ref().map(|c| c.0),
            category: None,
            start_month: p.start_month.clone(),
            end_month: p.end_month.clone(),
        })?;
        Ok(ExpectedPaymentChange {
            name: p.name.trim().to_owned(),
            payer: p.payer.trim().to_owned(),
            account: account.map(|a| a.name),
            min: p.min,
            max: p.max,
            day: p.day,
            category: category.map(|c| c.1),
            start_month: p.start_month.clone(),
        })
    }

    fn budget_edit(&mut self, b: &BudgetEdit) -> Result<BudgetChange> {
        let (category_id, category) = self.category_by_path(&b.category)?.ok_or_else(|| {
            crate::Error::Invalid(format!("there is no {:?} category.", b.category))
        })?;
        self.set_budget(category_id, &b.month, b.amount, false)?;
        Ok(BudgetChange {
            category,
            month: b.month.clone(),
            amount: b.amount,
        })
    }

    fn add_category_edit(&mut self, c: &NewCategoryEdit) -> Result<CategoryChange> {
        let (id, path, added) = match self.category_by_path(&c.path)? {
            Some((id, path)) => (id, path, false),
            None => {
                let parts: Vec<&str> = c.path.split('/').map(str::trim).collect();
                let id = match parts.as_slice() {
                    [name] => {
                        self.add_category(name, None, c.kind.as_deref().unwrap_or("expense"))?
                    }
                    [parent, name] => {
                        let (parent, _) = self.category_by_path(parent)?.ok_or_else(|| {
                            crate::Error::Invalid(format!(
                                "there is no {parent:?} category to put it under."
                            ))
                        })?;
                        self.add_category(name, Some(parent), "expense")?
                    }
                    _ => return invalid("a path is a category or \"Parent / Child\"."),
                };
                let (_, path) = self
                    .category_by_path(&c.path)?
                    .unwrap_or((id, c.path.clone()));
                (id, path, true)
            }
        };
        if c.tier.is_some() {
            self.set_category_tier(id, c.tier.as_deref())?;
        }
        Ok(CategoryChange {
            path,
            tier: c.tier.clone(),
            added,
        })
    }

    fn transaction_edit(&mut self, t: &TransactionEdit, by: EditsBy) -> Result<TransactionChange> {
        let found: Option<(String, i64, String, Option<String>)> = self
            .conn
            .query_row(
                "SELECT t.date, t.amount_cents, t.description,
                        CASE WHEN p.name IS NULL THEN c.name ELSE p.name || ' / ' || c.name END
                 FROM transactions t
                 LEFT JOIN categories c ON c.id = t.category_id
                 LEFT JOIN categories p ON p.id = c.parent_id
                 WHERE t.id = ?1",
                [t.id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((date, amount, description, from)) = found else {
            return invalid("no such transaction.");
        };
        match (date != t.date, amount != t.amount.0) {
            (true, true) => return invalid("date and amount changed."),
            (true, false) => return invalid("date changed."),
            (false, true) => return invalid("amount changed."),
            (false, false) => {}
        }
        let (category_id, to) = self.category_by_path(&t.category)?.ok_or_else(|| {
            crate::Error::Invalid(format!("there is no {:?} category.", t.category))
        })?;
        self.conn.execute(
            "UPDATE transactions SET category_id = ?1, category_by = ?3 WHERE id = ?2",
            params![category_id, t.id, by.category_by()],
        )?;
        let note = t
            .note
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_owned);
        if let Some(n) = &note {
            self.conn.execute(
                "UPDATE transactions SET note = ?1 WHERE id = ?2",
                params![n, t.id],
            )?;
        }
        if t.big_ticket.is_some() {
            self.set_transaction_big_ticket(t.id, t.big_ticket)?;
        }
        Ok(TransactionChange {
            id: t.id,
            date,
            description,
            amount: Cents(amount),
            from_category: from,
            to_category: to,
            note,
            big_ticket: t.big_ticket,
        })
    }

    fn set_aside_edit(&mut self, s: &SetAsideEdit) -> Result<SetAsideChange> {
        let (category_id, category) = self.category_by_path(&s.category)?.ok_or_else(|| {
            crate::Error::Invalid(format!("there is no {:?} category.", s.category))
        })?;
        self.save_virtual_schedule(VirtualSchedule {
            id: 0,
            name: s.name.clone(),
            kind: "set_aside".into(),
            amount: s.amount,
            day: s.day,
            start_month: s.start_month.clone(),
            end_month: s.end_month.clone(),
            category_id,
            income_category_id: None,
        })?;
        Ok(SetAsideChange {
            name: s.name.trim().to_owned(),
            category,
            amount: s.amount,
            start_month: s.start_month.clone(),
            end_month: s.end_month.clone(),
        })
    }
}
