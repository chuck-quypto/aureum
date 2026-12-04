//! The category health check. It looks at the last 12 full months and
//! proposes changes the owner approves one at a time; nothing changes the
//! category tree on its own. A proposal is one of:
//! - `split`: a catch-all, or a category holding over 15% of spending, has
//!   a merchant that could have its own category.
//! - `merge`: a category under $200 a year, or unused for 12 months, folds
//!   into its parent (or Other expenses). `remove` when it was never used.
//! - `rule`: the owner keeps correcting what a rule picks.
//! - `budget`: a budget was more than 25% off in each of the last 3 months.
//!
//! Accepted merges and splits recategorize history; each moved transaction
//! keeps its old category in `category_history`.

use crate::review::group_of;
use crate::{Error, Result, Vault, check_month, invalid, month_end, next_month, previous_month};
use aureum_core::Cents;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

/// Share of spending above which a category may be too broad.
const BROAD_SHARE: f64 = 0.15;
/// Share above which a catch-all is worth splitting.
const CATCH_ALL_SHARE: f64 = 0.05;
/// A merchant this large a part of a category is the category (a mortgage).
const ONE_MERCHANT_SHARE: f64 = 0.8;
/// Yearly spending under which a category may not be worth keeping.
const SMALL_CENTS: i64 = 20_000;
/// How far off a budget must be, each month, to suggest a new amount.
const BUDGET_OFF: f64 = 0.25;
/// Corrections of one rule before suggesting it pick something else.
const CORRECTIONS: i64 = 3;
/// Months a dismissed proposal stays hidden.
const DISMISS_MONTHS: usize = 6;
const DISMISSED_KEY: &str = "category_health_dismissed";
const CATCH_ALLS: &[&str] = &[
    "other",
    "other expenses",
    "general merchandise",
    "misc",
    "miscellaneous",
    "shopping",
];

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE category_history (
    transaction_id  INTEGER NOT NULL REFERENCES transactions(id) ON DELETE CASCADE,
    -- the split part, when the category was on one
    split_position  INTEGER,
    old_category    TEXT NOT NULL,
    new_category_id INTEGER REFERENCES categories(id) ON DELETE SET NULL,
    -- merge, split or rule
    reason          TEXT NOT NULL,
    changed_at      TEXT NOT NULL
);
CREATE INDEX category_history_transaction ON category_history (transaction_id);
"#;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct HealthMerchant {
    pub field: String,
    pub key: String,
    pub total: Cents,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct HealthProposal {
    /// Stable id, such as "merge:12", used to accept or dismiss it.
    pub key: String,
    /// split, merge, remove, rule or budget.
    pub kind: String,
    pub category_id: i64,
    pub category: String,
    /// Why, in a sentence.
    pub reason: String,
    /// Where a merge goes, or what a rule should pick.
    pub target_id: Option<i64>,
    pub target: Option<String>,
    pub rule_id: Option<i64>,
    /// The suggested budget.
    pub amount: Option<Cents>,
    /// A split's largest merchants, to pick one to move.
    pub merchants: Vec<HealthMerchant>,
}

/// What the owner picked when accepting a split.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct HealthChoice {
    pub field: Option<String>,
    pub key: Option<String>,
    /// The new category's name.
    pub name: Option<String>,
}

struct Cat {
    id: i64,
    parent_id: Option<i64>,
    name: String,
    path: String,
    kind: String,
}

impl Vault {
    /// Proposals for `month` (the current month), dismissed ones left out.
    pub fn category_health(&self, month: &str) -> Result<Vec<HealthProposal>> {
        check_month(month)?;
        let dismissed = self.dismissed()?;
        Ok(self
            .proposals(month)?
            .into_iter()
            .filter(|p| {
                dismissed
                    .get(&p.key)
                    .is_none_or(|until| until.as_str() <= month)
            })
            .collect())
    }

    /// Hides a proposal for six months.
    pub fn dismiss_health_proposal(&mut self, key: &str, month: &str) -> Result<()> {
        check_month(month)?;
        let mut dismissed = self.dismissed()?;
        let mut until = month.to_owned();
        for _ in 0..DISMISS_MONTHS {
            until = next_month(&until);
        }
        dismissed.insert(key.to_owned(), until);
        let json = serde_json::to_string(&dismissed).map_err(|e| Error::Invalid(e.to_string()))?;
        self.meta_set(DISMISSED_KEY, &json)
    }

    /// Carries out a proposal. Returns how many transactions changed
    /// category (for a budget, 0).
    pub fn accept_health_proposal(
        &mut self,
        key: &str,
        month: &str,
        choice: &HealthChoice,
    ) -> Result<usize> {
        check_month(month)?;
        let Some(p) = self.proposals(month)?.into_iter().find(|p| p.key == key) else {
            return Err(Error::Missing("That suggestion"));
        };
        match p.kind.as_str() {
            "merge" | "remove" => {
                let target = p
                    .target_id
                    .ok_or(Error::Missing("The category to merge into"))?;
                let tx = self.tx()?;
                let n = merge(&tx, p.category_id, target)?;
                tx.commit()?;
                Ok(n)
            }
            "rule" => {
                let (rule_id, target) = (p.rule_id.unwrap_or(0), p.target_id.unwrap_or(0));
                let tx = self.tx()?;
                tx.execute(
                    "UPDATE rules SET category_id = ?2 WHERE id = ?1",
                    params![rule_id, target],
                )?;
                let ids = ids(
                    &tx,
                    "SELECT id FROM transactions WHERE rule_id = ?1 AND category_by = 'rule'
                       AND category_id IS ?2",
                    params![rule_id, p.category_id],
                )?;
                recategorize(&tx, &ids, &p.category, target, "rule", "rule")?;
                tx.commit()?;
                Ok(ids.len())
            }
            "budget" => {
                let rollover: bool = self
                    .conn
                    .query_row(
                        "SELECT rollover FROM budgets WHERE category_id = ?1 AND month <= ?2
                         ORDER BY month DESC LIMIT 1",
                        params![p.category_id, month],
                        |r| r.get(0),
                    )
                    .optional()?
                    .unwrap_or(false);
                self.set_budget(p.category_id, month, p.amount.unwrap_or_default(), rollover)?;
                Ok(0)
            }
            _ => self.accept_split(&p, choice),
        }
    }

    fn accept_split(&mut self, p: &HealthProposal, choice: &HealthChoice) -> Result<usize> {
        let (Some(field), Some(key)) = (choice.field.as_deref(), choice.key.as_deref()) else {
            return invalid("Pick a merchant to move.");
        };
        let name = choice.name.as_deref().unwrap_or("").trim();
        if name.is_empty() {
            return invalid("Name the new category.");
        }
        let cats = categories(&self.conn)?;
        let cat = cats
            .iter()
            .find(|c| c.id == p.category_id)
            .ok_or(Error::Missing("That category"))?;
        // A child gets a sibling; a top-level catch-all, another top-level
        // category; any other top-level category, a child.
        let parent = match cat.parent_id {
            Some(parent) => Some(parent),
            None if is_catch_all(&cat.name) => None,
            None => Some(cat.id),
        };
        let new_id = self.add_category(name, parent, &cat.kind)?;
        self.categorize_group(field, key, &[], new_id, true)?;
        let tx = self.tx()?;
        let moved: Vec<i64> = {
            let mut stmt = tx.prepare(
                "SELECT id, description, merchant FROM transactions t WHERE category_id = ?1
                   AND NOT EXISTS (SELECT 1 FROM splits s WHERE s.transaction_id = t.id)",
            )?;
            let rows = stmt.query_map([p.category_id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })?;
            let mut out = Vec::new();
            for row in rows {
                let (id, description, merchant) = row?;
                let (f, k) = group_of(&description, merchant.as_deref());
                if f == field && k == key {
                    out.push(id);
                }
            }
            out
        };
        recategorize(&tx, &moved, &p.category, new_id, "split", "group")?;
        tx.commit()?;
        Ok(moved.len())
    }

    fn dismissed(&self) -> Result<BTreeMap<String, String>> {
        Ok(self
            .meta_get(DISMISSED_KEY)?
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default())
    }

    fn proposals(&self, month: &str) -> Result<Vec<HealthProposal>> {
        let cats = categories(&self.conn)?;
        let by_id: HashMap<i64, &Cat> = cats.iter().map(|c| (c.id, c)).collect();
        let from = {
            let mut m = month.to_owned();
            for _ in 0..12 {
                m = previous_month(&m);
            }
            format!("{m}-01")
        };
        let to = month_end(&previous_month(month));
        // Net spending in each category itself (children separate).
        let spent: HashMap<i64, i64> = {
            let mut stmt = self.conn.prepare(
                "SELECT category_id, -sum(amount_cents) FROM bank_ledger
                 WHERE date BETWEEN ?1 AND ?2 AND category_id IS NOT NULL GROUP BY category_id",
            )?;
            let rows = stmt.query_map(params![from, to], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let total: i64 = cats
            .iter()
            .filter(|c| c.kind == "expense")
            .map(|c| spent.get(&c.id).copied().unwrap_or(0).max(0))
            .sum();
        let first: Option<String> =
            self.conn
                .query_row("SELECT min(date) FROM transactions", [], |r| r.get(0))?;
        let full_year = first.is_some_and(|f| f <= from);
        let has_children = |id: i64| cats.iter().any(|c| c.parent_id == Some(id));
        let other = cats.iter().find(|c| {
            c.kind == "expense"
                && c.parent_id.is_none()
                && c.name.eq_ignore_ascii_case("other expenses")
        });

        let mut out = Vec::new();
        // Splits.
        for c in cats.iter().filter(|c| c.kind == "expense") {
            let own = spent.get(&c.id).copied().unwrap_or(0);
            if total <= 0 || own <= 0 {
                continue;
            }
            let share = own as f64 / total as f64;
            let catch_all = is_catch_all(&c.name);
            if !(share > BROAD_SHARE || (catch_all && share > CATCH_ALL_SHARE)) {
                continue;
            }
            let merchants = self.merchants_in(c.id, &from, &to)?;
            let top = merchants.first().map_or(0, |m| m.total.0);
            if merchants.len() < 2 || top as f64 > ONE_MERCHANT_SHARE * own as f64 {
                continue;
            }
            let pct = (share * 100.0).round();
            out.push(HealthProposal {
                key: format!("split:{}", c.id),
                kind: "split".into(),
                category_id: c.id,
                category: c.path.clone(),
                reason: if catch_all {
                    format!("{} is a catch-all holding {pct}% of your spending over the last 12 months. Giving its biggest merchant a category of its own makes the picture clearer.", c.path)
                } else {
                    format!("{} holds {pct}% of your spending over the last 12 months, enough to be worth splitting.", c.path)
                },
                target_id: None,
                target: None,
                rule_id: None,
                amount: None,
                merchants: merchants.into_iter().take(5).collect(),
            });
        }
        // Rules the owner keeps correcting.
        {
            let mut stmt = self.conn.prepare(
                "SELECT t.rule_id, r.category_id, t.category_id, count(*) FROM transactions t
                 JOIN rules r ON r.id = t.rule_id
                 WHERE t.category_by IN ('user', 'group') AND r.category_id IS NOT NULL
                   AND t.category_id IS NOT NULL AND t.category_id != r.category_id
                 GROUP BY 1, 2, 3 ORDER BY 1, 4 DESC",
            )?;
            let rows: Vec<(i64, i64, i64, i64)> = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                .collect::<rusqlite::Result<_>>()?;
            let mut seen = Vec::new();
            for (rule_id, from_cat, to_cat, count) in rows {
                if seen.contains(&rule_id) {
                    continue;
                }
                seen.push(rule_id);
                let corrections: i64 = self.conn.query_row(
                    "SELECT count(*) FROM transactions t JOIN rules r ON r.id = t.rule_id
                     WHERE t.rule_id = ?1 AND t.category_by IN ('user', 'group')
                       AND t.category_id IS NOT r.category_id",
                    [rule_id],
                    |r| r.get(0),
                )?;
                if count < CORRECTIONS || count * 2 < corrections {
                    continue;
                }
                let (Some(old), Some(new)) = (by_id.get(&from_cat), by_id.get(&to_cat)) else {
                    continue;
                };
                let pattern: String = self.conn.query_row(
                    "SELECT pattern FROM rules WHERE id = ?1",
                    [rule_id],
                    |r| r.get(0),
                )?;
                out.push(HealthProposal {
                    key: format!("rule:{rule_id}:{to_cat}"),
                    kind: "rule".into(),
                    category_id: from_cat,
                    category: old.path.clone(),
                    reason: format!(
                        "You moved {count} transactions matching \"{pattern}\" from {} to {}. Have the rule pick {} instead.",
                        old.path, new.path, new.path
                    ),
                    target_id: Some(to_cat),
                    target: Some(new.path.clone()),
                    rule_id: Some(rule_id),
                    amount: None,
                    merchants: Vec::new(),
                });
            }
        }
        // Budgets that are always well off.
        {
            let months = {
                let mut m = vec![previous_month(month)];
                m.push(previous_month(&m[0]));
                m.push(previous_month(&m[1]));
                m
            };
            let mut stmt = self
                .conn
                .prepare("SELECT DISTINCT category_id FROM budgets WHERE month IN (?1, ?2, ?3)")?;
            let budgeted: Vec<i64> = stmt
                .query_map(params![months[0], months[1], months[2]], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            for id in budgeted {
                let Some(c) = by_id.get(&id) else { continue };
                let mut off = true;
                let mut spent_total = 0;
                let mut budget_now = 0;
                for (i, m) in months.iter().enumerate() {
                    let budget: Option<i64> = self
                        .conn
                        .query_row(
                            "SELECT amount_cents FROM budgets WHERE category_id = ?1 AND month = ?2",
                            params![id, m],
                            |r| r.get(0),
                        )
                        .optional()?;
                    let spent = self.spent(id, m)?.0;
                    spent_total += spent;
                    match budget {
                        Some(b) if b > 0 && (spent - b).abs() as f64 > BUDGET_OFF * b as f64 => {
                            if i == 0 {
                                budget_now = b;
                            }
                        }
                        _ => off = false,
                    }
                }
                if !off {
                    continue;
                }
                let average = (spent_total.max(0) + 2) / 3;
                let suggested = (average + 999) / 1000 * 1000;
                out.push(HealthProposal {
                    key: format!("budget:{id}:{month}"),
                    kind: "budget".into(),
                    category_id: id,
                    category: c.path.clone(),
                    reason: format!(
                        "Spending in {} was more than 25% away from its {} budget in each of the last 3 months; it averaged {}.",
                        c.path,
                        Cents(budget_now).usd(),
                        Cents(average).usd()
                    ),
                    target_id: None,
                    target: None,
                    rule_id: None,
                    amount: Some(Cents(suggested)),
                    merchants: Vec::new(),
                });
            }
        }
        // Small or unused categories.
        if full_year {
            for c in cats.iter().filter(|c| c.kind == "expense") {
                if has_children(c.id) || is_catch_all(&c.name) {
                    continue;
                }
                let target = match c.parent_id {
                    Some(parent) => by_id.get(&parent).copied(),
                    None => other.filter(|o| o.id != c.id),
                };
                let Some(target) = target else { continue };
                let used: i64 = self.conn.query_row(
                    "SELECT count(*) FROM bank_ledger WHERE category_id = ?1 AND date BETWEEN ?2 AND ?3",
                    params![c.id, from, to],
                    |r| r.get(0),
                )?;
                let own = spent.get(&c.id).copied().unwrap_or(0);
                let scheduled: bool = self.conn.query_row(
                    "SELECT EXISTS (SELECT 1 FROM virtual_schedules
                                    WHERE category_id = ?1 OR income_category_id = ?1)",
                    [c.id],
                    |r| r.get(0),
                )?;
                let reason = if used == 0 && !scheduled {
                    format!("Nothing was put in {} in the last 12 months.", c.path)
                } else if used > 0 && own > 0 && own < SMALL_CENTS {
                    format!(
                        "{} came to only {} over the last 12 months.",
                        c.path,
                        Cents(own).usd()
                    )
                } else {
                    continue;
                };
                let ever: bool = self.conn.query_row(
                    "SELECT EXISTS (SELECT 1 FROM transactions WHERE category_id = ?1)
                         OR EXISTS (SELECT 1 FROM splits WHERE category_id = ?1)",
                    [c.id],
                    |r| r.get(0),
                )?;
                out.push(HealthProposal {
                    key: format!("merge:{}", c.id),
                    kind: if ever { "merge" } else { "remove" }.into(),
                    category_id: c.id,
                    category: c.path.clone(),
                    reason,
                    target_id: Some(target.id),
                    target: Some(target.path.clone()),
                    rule_id: None,
                    amount: None,
                    merchants: Vec::new(),
                });
            }
        }
        Ok(out)
    }

    /// Merchant groups of money out in one category, largest first.
    fn merchants_in(&self, category_id: i64, from: &str, to: &str) -> Result<Vec<HealthMerchant>> {
        let mut stmt = self.conn.prepare(
            "SELECT t.description, t.merchant, t.amount_cents FROM transactions t
             WHERE t.category_id = ?1 AND COALESCE(t.budget_date, t.date) BETWEEN ?2 AND ?3
               AND NOT EXISTS (SELECT 1 FROM splits s WHERE s.transaction_id = t.id)",
        )?;
        let rows = stmt.query_map(params![category_id, from, to], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?;
        let mut groups: BTreeMap<(String, String), (i64, i64)> = BTreeMap::new();
        for row in rows {
            let (description, merchant, amount) = row?;
            let (field, key) = group_of(&description, merchant.as_deref());
            let g = groups.entry((field.to_owned(), key)).or_default();
            g.0 -= amount;
            g.1 += 1;
        }
        let mut out: Vec<HealthMerchant> = groups
            .into_iter()
            .filter(|(_, (total, _))| *total > 0)
            .map(|((field, key), (total, count))| HealthMerchant {
                field,
                key,
                total: Cents(total),
                count,
            })
            .collect();
        out.sort_by(|a, b| b.total.cmp(&a.total).then(a.key.cmp(&b.key)));
        Ok(out)
    }
}

fn is_catch_all(name: &str) -> bool {
    CATCH_ALLS.contains(&name.to_lowercase().as_str())
}

fn categories(conn: &rusqlite::Connection) -> Result<Vec<Cat>> {
    let mut stmt = conn.prepare(
        "SELECT c.id, c.parent_id, c.name, c.kind,
                CASE WHEN p.name IS NULL THEN c.name ELSE p.name || ' / ' || c.name END
         FROM categories c LEFT JOIN categories p ON p.id = c.parent_id ORDER BY 5",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Cat {
            id: r.get(0)?,
            parent_id: r.get(1)?,
            name: r.get(2)?,
            kind: r.get(3)?,
            path: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn ids(tx: &rusqlite::Connection, sql: &str, args: impl rusqlite::Params) -> Result<Vec<i64>> {
    let mut stmt = tx.prepare(sql)?;
    let rows = stmt.query_map(args, |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Moves whole transactions to `new_id`, logging the old category.
fn recategorize(
    tx: &rusqlite::Connection,
    ids: &[i64],
    old: &str,
    new_id: i64,
    reason: &str,
    by: &str,
) -> Result<()> {
    let now = crate::now_utc();
    let mut log = tx.prepare(
        "INSERT INTO category_history (transaction_id, old_category, new_category_id, reason, changed_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    let mut set =
        tx.prepare("UPDATE transactions SET category_id = ?2, category_by = ?3 WHERE id = ?1")?;
    for id in ids {
        log.execute(params![id, old, new_id, reason, now])?;
        set.execute(params![id, new_id, by])?;
    }
    Ok(())
}

/// Folds category `from` into `into` and deletes it. Returns the
/// transactions (and split parts) moved.
fn merge(tx: &rusqlite::Connection, from: i64, into: i64) -> Result<usize> {
    let old: String = tx.query_row(
        "SELECT CASE WHEN p.name IS NULL THEN c.name ELSE p.name || ' / ' || c.name END
         FROM categories c LEFT JOIN categories p ON p.id = c.parent_id WHERE c.id = ?1",
        [from],
        |r| r.get(0),
    )?;
    let now = crate::now_utc();
    let mut n = tx.execute(
        "INSERT INTO category_history (transaction_id, old_category, new_category_id, reason, changed_at)
         SELECT id, ?2, ?3, 'merge', ?4 FROM transactions WHERE category_id = ?1",
        params![from, old, into, now],
    )?;
    n += tx.execute(
        "INSERT INTO category_history
            (transaction_id, split_position, old_category, new_category_id, reason, changed_at)
         SELECT transaction_id, position, ?2, ?3, 'merge', ?4 FROM splits WHERE category_id = ?1",
        params![from, old, into, now],
    )?;
    tx.execute(
        "UPDATE transactions SET category_id = ?2 WHERE category_id = ?1",
        params![from, into],
    )?;
    tx.execute(
        "UPDATE splits SET category_id = ?2 WHERE category_id = ?1",
        params![from, into],
    )?;
    tx.execute(
        "INSERT INTO budgets (category_id, month, amount_cents, rollover)
         SELECT ?2, month, amount_cents, rollover FROM budgets WHERE category_id = ?1
         ON CONFLICT (category_id, month) DO UPDATE SET
            amount_cents = budgets.amount_cents + excluded.amount_cents",
        params![from, into],
    )?;
    for sql in [
        "UPDATE rules SET category_id = ?2 WHERE category_id = ?1",
        "UPDATE virtual_schedules SET category_id = ?2 WHERE category_id = ?1",
        "UPDATE virtual_schedules SET income_category_id = ?2 WHERE income_category_id = ?1",
        "UPDATE merchant_suggestions SET category_id = ?2 WHERE category_id = ?1",
        "UPDATE categories SET parent_id = ?2 WHERE parent_id = ?1",
    ] {
        tx.execute(sql, params![from, into])?;
    }
    tx.execute("DELETE FROM categories WHERE id = ?1", [from])?;
    Ok(n)
}
