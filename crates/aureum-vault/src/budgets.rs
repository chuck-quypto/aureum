use crate::{Result, Vault, check_month, invalid, month_end, next_month, previous_month};
use aureum_core::Cents;
use rusqlite::params;
use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct BudgetLine {
    pub category_id: i64,
    pub category: String,
    pub budgeted: Cents,
    /// Unspent (or overspent) amount carried in from earlier rollover months.
    pub carried_in: Cents,
    /// Net spending this month: purchases minus refunds, as a positive number.
    pub spent: Cents,
    /// `budgeted + carried_in - spent`.
    pub remaining: Cents,
    pub rollover: bool,
    /// Average monthly spending over up to three earlier months with data.
    pub average: Cents,
}

/// A spending category with no budget this month.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct UnbudgetedLine {
    pub category_id: i64,
    pub category: String,
    pub spent: Cents,
    pub average: Cents,
    /// Some of its subcategories have their own budget; `spent` and
    /// `average` leave those out.
    pub partly_budgeted: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct BudgetReport {
    pub month: String,
    pub lines: Vec<BudgetLine>,
    pub total_budgeted: Cents,
    pub total_spent: Cents,
    /// Spending in expense categories that have no budget this month.
    pub unbudgeted_spent: Cents,
    /// Top-level spending categories without a budget that had spending
    /// this month or in the months behind the average, largest first.
    pub unbudgeted: Vec<UnbudgetedLine>,
}

impl Vault {
    /// Sets the budget for a category in a month. With `rollover`, what is
    /// left (or overspent) at month end carries into the next month's
    /// budget for the same category.
    pub fn set_budget(
        &mut self,
        category_id: i64,
        month: &str,
        amount: Cents,
        rollover: bool,
    ) -> Result<()> {
        check_month(month)?;
        if amount.is_negative() {
            return invalid("A budget cannot be negative.");
        }
        self.conn.execute(
            "INSERT INTO budgets (category_id, month, amount_cents, rollover) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (category_id, month) DO UPDATE SET
                amount_cents = excluded.amount_cents, rollover = excluded.rollover",
            params![category_id, month, amount.0, rollover],
        )?;
        Ok(())
    }

    pub fn delete_budget(&mut self, category_id: i64, month: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM budgets WHERE category_id = ?1 AND month = ?2",
            params![category_id, month],
        )?;
        Ok(())
    }

    /// Copies every budget from `from` into `to`, keeping any already set in `to`.
    pub fn copy_budgets(&mut self, from: &str, to: &str) -> Result<usize> {
        check_month(from)?;
        check_month(to)?;
        Ok(self.conn.execute(
            "INSERT OR IGNORE INTO budgets (category_id, month, amount_cents, rollover)
             SELECT category_id, ?2, amount_cents, rollover FROM budgets WHERE month = ?1",
            params![from, to],
        )?)
    }

    /// Net spending (positive) for a category and its children in a month.
    pub(crate) fn spent(&self, category_id: i64, month: &str) -> Result<Cents> {
        let net: i64 = self.conn.query_row(
            "SELECT COALESCE(sum(amount_cents), 0) FROM ledger
             WHERE date BETWEEN ?2 AND ?3
               AND category_id IN (SELECT id FROM categories WHERE id = ?1 OR parent_id = ?1)",
            params![category_id, format!("{month}-01"), month_end(month)],
            |r| r.get(0),
        )?;
        Ok(Cents(-net))
    }

    pub fn budget_report(&self, month: &str) -> Result<BudgetReport> {
        check_month(month)?;
        let mut stmt = self.conn.prepare(
            "SELECT b.category_id,
                    CASE WHEN p.name IS NULL THEN c.name ELSE p.name || ' / ' || c.name END,
                    b.amount_cents, b.rollover
             FROM budgets b JOIN categories c ON c.id = b.category_id
             LEFT JOIN categories p ON p.id = c.parent_id
             WHERE b.month = ?1 ORDER BY 2",
        )?;
        let budgets: Vec<(i64, String, i64, bool)> = stmt
            .query_map([month], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut lines = Vec::new();
        for (category_id, category, amount, rollover) in budgets {
            let carried_in = self.carry_into(category_id, month)?;
            let spent = self.spent(category_id, month)?;
            lines.push(BudgetLine {
                category_id,
                category,
                budgeted: Cents(amount),
                carried_in,
                spent,
                remaining: Cents(amount) + carried_in - spent,
                rollover,
                average: self.average_spent(category_id, month)?,
            });
        }
        let unbudgeted: i64 = self.conn.query_row(
            "SELECT COALESCE(sum(l.amount_cents), 0) FROM ledger l
             JOIN categories c ON c.id = l.category_id
             WHERE l.date BETWEEN ?1 AND ?2 AND c.kind = 'expense'
               AND c.id NOT IN (SELECT category_id FROM budgets WHERE month = ?3)
               AND (c.parent_id IS NULL
                    OR c.parent_id NOT IN (SELECT category_id FROM budgets WHERE month = ?3))",
            params![format!("{month}-01"), month_end(month), month],
            |r| r.get(0),
        )?;
        let budgeted: Vec<i64> = lines.iter().map(|l| l.category_id).collect();
        let mut unbudgeted_lines = Vec::new();
        for (category_id, category) in self.top_expense_categories()? {
            if budgeted.contains(&category_id) {
                continue;
            }
            // Children with their own budget are counted on their own line.
            let budgeted_children: Vec<i64> = self
                .children(category_id)?
                .into_iter()
                .filter(|c| budgeted.contains(c))
                .collect();
            let outside = |v: &Self, m: &str| -> Result<Cents> {
                let mut spent = v.spent(category_id, m)?;
                for c in &budgeted_children {
                    spent = spent - v.spent(*c, m)?;
                }
                Ok(spent)
            };
            let spent = outside(self, month)?;
            let average = self.average_of(month, outside)?;
            if spent != Cents::ZERO || average != Cents::ZERO {
                unbudgeted_lines.push(UnbudgetedLine {
                    category_id,
                    category,
                    spent,
                    average,
                    partly_budgeted: !budgeted_children.is_empty(),
                });
            }
        }
        unbudgeted_lines.sort_by_key(|u| std::cmp::Reverse(u.spent.0.max(u.average.0)));
        Ok(BudgetReport {
            unbudgeted: unbudgeted_lines,
            month: month.to_owned(),
            total_budgeted: lines.iter().map(|l| l.budgeted).sum(),
            total_spent: lines.iter().map(|l| l.spent).sum(),
            unbudgeted_spent: Cents(-unbudgeted),
            lines,
        })
    }

    fn top_expense_categories(&self) -> Result<Vec<(i64, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name FROM categories WHERE parent_id IS NULL AND kind = 'expense' ORDER BY name",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The earlier months, up to three, that the average covers: those on
    /// or after the month of the first transaction.
    fn average_months(&self, month: &str) -> Result<Vec<String>> {
        let first: Option<String> = self.conn.query_row(
            "SELECT substr(min(date), 1, 7) FROM transactions",
            [],
            |r| r.get(0),
        )?;
        let Some(first) = first else {
            return Ok(Vec::new());
        };
        let mut months = Vec::new();
        let mut m = previous_month(month);
        while months.len() < 3 && m.as_str() >= first.as_str() {
            months.push(m.clone());
            m = previous_month(&m);
        }
        Ok(months)
    }

    /// Average monthly net spending before `month`, rounded to the cent.
    fn average_spent(&self, category_id: i64, month: &str) -> Result<Cents> {
        self.average_of(month, |v, m| v.spent(category_id, m))
    }

    fn average_of(
        &self,
        month: &str,
        spent: impl Fn(&Self, &str) -> Result<Cents>,
    ) -> Result<Cents> {
        let months = self.average_months(month)?;
        if months.is_empty() {
            return Ok(Cents::ZERO);
        }
        let mut total = 0;
        for m in &months {
            total += spent(self, m)?.0;
        }
        let n = months.len() as i64;
        Ok(Cents((total + total.signum() * n / 2) / n))
    }

    fn children(&self, category_id: i64) -> Result<Vec<i64>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id FROM categories WHERE parent_id = ?1")?;
        let rows = stmt.query_map([category_id], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Sets a budget for each top-level spending category that has none in
    /// `month`, from its average over the months before, rounded up to the
    /// next $10. Categories that averaged nothing, or that already have a
    /// budgeted subcategory (a parent budget would count it twice), are
    /// skipped. Returns how many budgets were set.
    pub fn budgets_from_average(&mut self, month: &str) -> Result<usize> {
        check_month(month)?;
        let report = self.budget_report(month)?;
        let mut set = 0;
        for line in report.unbudgeted {
            if line.average.0 <= 0 || line.partly_budgeted {
                continue;
            }
            let rounded = (line.average.0 + 999) / 1000 * 1000;
            self.set_budget(line.category_id, month, Cents(rounded), false)?;
            set += 1;
        }
        Ok(set)
    }

    /// What carries into `month` for a category: the running remainder of
    /// the unbroken run of rollover months immediately before it.
    fn carry_into(&self, category_id: i64, month: &str) -> Result<Cents> {
        let mut stmt = self.conn.prepare(
            "SELECT month, amount_cents, rollover FROM budgets
             WHERE category_id = ?1 AND month < ?2 ORDER BY month",
        )?;
        let earlier: Vec<(String, i64, bool)> = stmt
            .query_map(params![category_id, month], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut carry = Cents::ZERO;
        let mut expected_next: Option<String> = None;
        for (m, amount, rollover) in earlier {
            if expected_next.as_deref().is_some_and(|e| e != m) {
                carry = Cents::ZERO; // a gap breaks the chain
            }
            carry = if rollover {
                carry + Cents(amount) - self.spent(category_id, &m)?
            } else {
                Cents::ZERO
            };
            expected_next = Some(next_month(&m));
        }
        if expected_next.as_deref() != Some(month) {
            return Ok(Cents::ZERO);
        }
        Ok(carry)
    }
}
