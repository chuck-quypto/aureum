use crate::{Error, Result, Vault, invalid};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Category {
    pub id: i64,
    pub parent_id: Option<i64>,
    pub name: String,
    /// `income`, `expense` or `transfer`.
    pub kind: String,
    /// "Parent / Child" for display.
    pub path: String,
    /// `everyday` or `big_ticket` as set on this category; none inherits.
    pub tier: Option<String>,
    /// For income: recurring (pays the everyday budget) or other, as set on
    /// this category; none inherits.
    pub recurring: Option<bool>,
    /// For income: whether it counts as recurring, after inheriting and
    /// going by its name.
    pub counts_as_recurring: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Rule {
    #[serde(default)]
    pub id: i64,
    pub priority: i64,
    /// `description`, `merchant` or `source_category`.
    pub field: String,
    /// Case-insensitive text the field must contain.
    pub pattern: String,
    #[serde(default)]
    pub account_id: Option<i64>,
    #[serde(default)]
    pub category_id: Option<i64>,
    /// Clean merchant name to set.
    #[serde(default)]
    pub merchant: Option<String>,
    /// Matching transactions count toward the month whose day `month_day`
    /// is nearest their date, for payments the bank posts early or late.
    #[serde(default)]
    pub month_day: Option<i64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct RuleMatch {
    pub transaction_id: i64,
    pub date: String,
    pub description: String,
    pub rule_id: i64,
    pub category_id: Option<i64>,
    pub merchant: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct RuleRun {
    pub matches: Vec<RuleMatch>,
    pub applied: bool,
}

const KINDS: [&str; 3] = ["income", "expense", "transfer"];

impl Vault {
    pub fn categories(&self) -> Result<Vec<Category>> {
        let mut stmt = self.conn.prepare(
            "SELECT c.id, c.parent_id, c.name, c.kind,
                    CASE WHEN p.name IS NULL THEN c.name ELSE p.name || ' / ' || c.name END,
                    c.tier, c.recurring, p.recurring, p.name
             FROM categories c LEFT JOIN categories p ON p.id = c.parent_id
             ORDER BY CASE c.kind WHEN 'income' THEN 0 WHEN 'expense' THEN 1 ELSE 2 END,
                      COALESCE(p.name, c.name), c.parent_id IS NOT NULL, c.name",
        )?;
        let rows = stmt.query_map([], |r| {
            let name: String = r.get(2)?;
            let kind: String = r.get(3)?;
            let recurring: Option<bool> = r.get(6)?;
            let parent_recurring: Option<bool> = r.get(7)?;
            let parent_name: Option<String> = r.get(8)?;
            let counts_as_recurring = kind == "income"
                && recurring.or(parent_recurring).unwrap_or_else(|| {
                    crate::decum::recurring_by_name(parent_name.as_deref(), &name)
                });
            Ok(Category {
                id: r.get(0)?,
                parent_id: r.get(1)?,
                name,
                kind,
                path: r.get(4)?,
                tier: r.get(5)?,
                recurring,
                counts_as_recurring,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Adds a category. A child takes its parent's kind.
    pub fn add_category(&mut self, name: &str, parent_id: Option<i64>, kind: &str) -> Result<i64> {
        let name = category_name(name)?;
        let kind = match parent_id {
            Some(parent) => self
                .conn
                .query_row("SELECT kind FROM categories WHERE id = ?1", [parent], |r| {
                    r.get::<_, String>(0)
                })
                .optional()?
                .ok_or(Error::Missing("The parent category"))?,
            None if KINDS.contains(&kind) => kind.to_owned(),
            None => return invalid("A category is income, expense or transfer."),
        };
        let duplicate: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM categories WHERE parent_id IS ?1 AND lower(name) = lower(?2)",
                params![parent_id, name],
                |r| r.get(0),
            )
            .optional()?;
        if duplicate.is_some() {
            return invalid(format!(
                "There is already a category called {name:?} there."
            ));
        }
        self.conn.execute(
            "INSERT INTO categories (parent_id, name, kind) VALUES (?1, ?2, ?3)",
            params![parent_id, name, kind],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn rename_category(&mut self, id: i64, name: &str) -> Result<()> {
        let name = category_name(name)?;
        let n = self.conn.execute(
            "UPDATE categories SET name = ?1 WHERE id = ?2",
            params![name, id],
        )?;
        if n == 0 {
            return Err(Error::Missing("That category"));
        }
        Ok(())
    }

    /// Changes a top-level category's kind; its children follow.
    pub fn set_category_kind(&mut self, id: i64, kind: &str) -> Result<()> {
        if !KINDS.contains(&kind) {
            return invalid("A category is income, expense or transfer.");
        }
        let tx = self.tx()?;
        let n = tx.execute(
            "UPDATE categories SET kind = ?1 WHERE id = ?2 OR parent_id = ?2",
            params![kind, id],
        )?;
        if n == 0 {
            return Err(Error::Missing("That category"));
        }
        tx.commit()?;
        Ok(())
    }

    /// Deletes a category. Its transactions become uncategorized and its
    /// children move up to the top level.
    pub fn delete_category(&mut self, id: i64) -> Result<()> {
        let n = self
            .conn
            .execute("DELETE FROM categories WHERE id = ?1", [id])?;
        if n == 0 {
            return Err(Error::Missing("That category"));
        }
        Ok(())
    }

    pub fn rules(&self) -> Result<Vec<Rule>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, priority, field, pattern, account_id, category_id, merchant, month_day
             FROM rules ORDER BY priority, id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Rule {
                id: r.get(0)?,
                priority: r.get(1)?,
                field: r.get(2)?,
                pattern: r.get(3)?,
                account_id: r.get(4)?,
                category_id: r.get(5)?,
                merchant: r.get(6)?,
                month_day: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Adds a rule (id 0) or replaces one. Returns its id.
    pub fn save_rule(&mut self, rule: Rule) -> Result<i64> {
        if !["description", "merchant", "source_category"].contains(&rule.field.as_str()) {
            return invalid("A rule matches description, merchant or source category.");
        }
        let pattern = rule.pattern.trim();
        if pattern.is_empty() {
            return invalid("Give the rule some text to match.");
        }
        let merchant = rule
            .merchant
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty());
        if rule.month_day.is_some_and(|d| !(1..=31).contains(&d)) {
            return invalid("The day of the month must be 1 to 31.");
        }
        if rule.category_id.is_none() && merchant.is_none() && rule.month_day.is_none() {
            return invalid("A rule needs a category, a merchant name or a budget day.");
        }
        let tx = self.tx()?;
        let id = if rule.id == 0 {
            tx.execute(
                "INSERT INTO rules (priority, field, pattern, account_id, category_id, merchant, month_day)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    rule.priority,
                    rule.field,
                    pattern,
                    rule.account_id,
                    rule.category_id,
                    merchant,
                    rule.month_day
                ],
            )?;
            tx.last_insert_rowid()
        } else {
            let n = tx.execute(
                "UPDATE rules SET priority = ?1, field = ?2, pattern = ?3, account_id = ?4,
                        category_id = ?5, merchant = ?6, month_day = ?7 WHERE id = ?8",
                params![
                    rule.priority,
                    rule.field,
                    pattern,
                    rule.account_id,
                    rule.category_id,
                    merchant,
                    rule.month_day,
                    rule.id
                ],
            )?;
            if n == 0 {
                return Err(Error::Missing("That rule"));
            }
            rule.id
        };
        set_budget_dates(&tx)?;
        tx.commit()?;
        Ok(id)
    }

    pub fn delete_rule(&mut self, id: i64) -> Result<()> {
        let tx = self.tx()?;
        tx.execute("DELETE FROM rules WHERE id = ?1", [id])?;
        set_budget_dates(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Runs the rules over transactions whose category the owner has not set.
    /// With `apply` false nothing changes; the result is a preview.
    pub fn run_rules(&mut self, apply: bool) -> Result<RuleRun> {
        let tx = self.tx()?;
        let matches = rule_matches(&tx, None)?;
        if apply {
            apply_matches(&tx, &matches)?;
            tx.commit()?;
        }
        Ok(RuleRun {
            matches,
            applied: apply,
        })
    }
}

impl Vault {
    /// Runs only `rule_ids` over uncategorized transactions (the ones the
    /// review queue lists), so new rules place what they match and nothing
    /// else moves: other stored rules don't run, and rows that already have
    /// a category, from a rule, the merchant list or a suggestion, stay as
    /// they are. Returns what it placed.
    pub(crate) fn place_uncategorized(&mut self, rule_ids: &[i64]) -> Result<Vec<RuleMatch>> {
        let tx = self.tx()?;
        let uncategorized: std::collections::HashSet<i64> = crate::review::uncategorized(&tx)?
            .into_iter()
            .map(|r| r.id)
            .collect();
        let matches: Vec<RuleMatch> = rule_matches(&tx, None)?
            .into_iter()
            .filter(|m| rule_ids.contains(&m.rule_id) && uncategorized.contains(&m.transaction_id))
            .collect();
        apply_matches(&tx, &matches)?;
        tx.commit()?;
        Ok(matches)
    }
}

fn category_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return invalid("Give the category a name of 1 to 80 characters.");
    }
    Ok(name.to_owned())
}

/// First matching rule for each eligible transaction. `only_import` limits
/// the run to rows added by one import.
/// id, field, lowercased pattern, account, category, merchant.
type RuleRow = (
    i64,
    String,
    String,
    Option<i64>,
    Option<i64>,
    Option<String>,
);

pub(crate) fn rule_matches(
    tx: &rusqlite::Connection,
    only_import: Option<i64>,
) -> Result<Vec<RuleMatch>> {
    let mut rules_stmt = tx.prepare(
        "SELECT id, field, lower(pattern), account_id, category_id, merchant
         FROM rules ORDER BY priority, id",
    )?;
    let rules: Vec<RuleRow> = rules_stmt
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    if rules.is_empty() {
        return Ok(Vec::new());
    }
    let mut stmt = tx.prepare(
        "SELECT id, account_id, date, description, merchant, source_category, category_id, category_by
         FROM transactions
         WHERE (category_by IS NULL OR category_by IN ('rule', 'merchants', 'suggester'))
           AND (?1 IS NULL OR import_id = ?1)
           AND NOT EXISTS (SELECT 1 FROM splits s WHERE s.transaction_id = transactions.id)
         ORDER BY date, id",
    )?;
    let mut rows = stmt.query([only_import])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let id: i64 = r.get(0)?;
        let account_id: i64 = r.get(1)?;
        let date: String = r.get(2)?;
        let description: String = r.get(3)?;
        let merchant: Option<String> = r.get(4)?;
        let source_category: Option<String> = r.get(5)?;
        let current_category: Option<i64> = r.get(6)?;
        let lowered = |s: &Option<String>| s.as_deref().unwrap_or("").to_lowercase();
        let fields = [
            ("description", description.to_lowercase()),
            ("merchant", lowered(&merchant)),
            ("source_category", lowered(&source_category)),
        ];
        let hit = rules.iter().find(|(_, field, pattern, account, _, _)| {
            account.is_none_or(|a| a == account_id)
                && fields
                    .iter()
                    .any(|(name, value)| name == field && value.contains(pattern.as_str()))
        });
        if let Some((rule_id, _, _, _, category_id, new_merchant)) = hit {
            let changes_category = category_id.is_some() && *category_id != current_category;
            let changes_merchant = new_merchant.is_some() && *new_merchant != merchant;
            if changes_category || changes_merchant {
                out.push(RuleMatch {
                    transaction_id: id,
                    date,
                    description,
                    rule_id: *rule_id,
                    category_id: category_id.or(current_category),
                    merchant: new_merchant.clone().or(merchant),
                });
            }
        }
    }
    Ok(out)
}

/// The date in the month before, of or after `date` whose day is `day`
/// (or the month's last day), nearest `date`; ties go to `date`'s month.
pub(crate) fn nearest_day(date: &str, day: i64) -> String {
    let (y, m): (i64, i64) = (
        date[..4].parse().unwrap_or(2000),
        date[5..7].parse().unwrap_or(1),
    );
    let on = |shift: i64| {
        let i = y * 12 + m - 1 + shift;
        let month = format!("{:04}-{:02}", i / 12, i % 12 + 1);
        let last: i64 = crate::month_end(&month)[8..].parse().unwrap_or(28);
        format!("{month}-{:02}", day.min(last))
    };
    let distance =
        |d: &String| (crate::import::day_number(d) - crate::import::day_number(date)).abs();
    let mut best = on(0);
    for shift in [-1, 1] {
        let candidate = on(shift);
        if distance(&candidate) < distance(&best) {
            best = candidate;
        }
    }
    best
}

/// Sets each transaction's budget date from the first rule with a budget
/// day that matches it (whatever set its category), and clears it where no
/// such rule matches any more.
type BudgetRow = (
    i64,
    i64,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<String>,
);

pub(crate) fn set_budget_dates(tx: &rusqlite::Connection) -> Result<()> {
    let rules: Vec<(String, String, Option<i64>, i64)> = tx
        .prepare(
            "SELECT field, lower(pattern), account_id, month_day FROM rules
             WHERE month_day IS NOT NULL ORDER BY priority, id",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let rows: Vec<BudgetRow> = tx
        .prepare(
            "SELECT t.id, t.account_id, t.date, lower(t.description), lower(t.merchant),
                    lower(t.source_category), t.budget_date, s.day, s.biweekly_anchor
             FROM transactions t LEFT JOIN income_streams s
               ON s.id = t.income_stream_id AND t.income_stream_extra = 0",
        )?
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut update = tx.prepare("UPDATE transactions SET budget_date = ?2 WHERE id = ?1")?;
    for (
        id,
        account_id,
        date,
        description,
        merchant,
        source_category,
        current,
        stream_day,
        anchor,
    ) in rows
    {
        let hit = rules.iter().find(|(field, pattern, account, _)| {
            let value = match field.as_str() {
                "description" => Some(&description),
                "merchant" => merchant.as_ref(),
                _ => source_category.as_ref(),
            };
            account.is_none_or(|a| a == account_id)
                && value.is_some_and(|v| v.contains(pattern.as_str()))
        });
        // A rule's budget day first, else the usual day of the income
        // payment it was placed as.
        let wanted = hit
            .map(|(_, _, _, day)| nearest_day(&date, *day))
            .or_else(|| {
                stream_day
                    .map(|day| crate::income_streams::payment_due(&date, day, anchor.as_deref()))
            })
            .filter(|d| *d != date);
        if wanted != current {
            update.execute(params![id, wanted])?;
        }
    }
    Ok(())
}

pub(crate) fn apply_matches(tx: &rusqlite::Connection, matches: &[RuleMatch]) -> Result<()> {
    let mut stmt = tx.prepare(
        "UPDATE transactions
         SET category_id = ?2, category_by = CASE WHEN ?2 IS NULL THEN category_by ELSE 'rule' END,
             rule_id = CASE WHEN ?2 IS NULL THEN rule_id ELSE ?4 END,
             merchant = ?3
         WHERE id = ?1",
    )?;
    for m in matches {
        stmt.execute(params![
            m.transaction_id,
            m.category_id,
            m.merchant,
            m.rule_id
        ])?;
    }
    Ok(())
}
