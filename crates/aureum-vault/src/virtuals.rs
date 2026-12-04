//! Virtual transactions: monthly entries no bank sends, so budgets and cash
//! flow show the money the way the owner thinks about it. See the V4
//! migration for how they reach the ledger.

use crate::{Result, Vault, check_month, invalid};
use aureum_core::Cents;
use rusqlite::params;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VirtualSchedule {
    #[serde(default)]
    pub id: i64,
    pub name: String,
    /// `gross_up`: each month, add `amount` as income in
    /// `income_category_id` and charge it to `category_id`.
    /// `set_aside`: each month, charge `amount` to `category_id`; real
    /// payments in that category come out of the set-aside instead.
    pub kind: String,
    pub amount: Cents,
    /// Day of the month the entries are dated.
    pub day: i64,
    pub start_month: String,
    pub end_month: Option<String>,
    pub category_id: i64,
    pub income_category_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct VirtualScheduleRow {
    #[serde(flatten)]
    pub schedule: VirtualSchedule,
    /// Charged to the category so far.
    pub charged: Cents,
    /// Set-asides: real payments taken from the set-aside so far.
    pub paid: Cents,
    /// Set-asides: charged minus paid. Negative means more was paid than
    /// set aside.
    pub reserve: Cents,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct VirtualEntry {
    pub schedule_id: i64,
    pub name: String,
    pub date: String,
    pub category_id: Option<i64>,
    pub category: Option<String>,
    pub amount: Cents,
    /// `charge`, `income` (a gross-up's income side) or `paid` (a real
    /// payment moved to the set-aside).
    pub role: String,
}

fn check(s: &VirtualSchedule) -> Result<()> {
    if s.name.trim().is_empty() {
        return invalid("Give the virtual transaction a name.");
    }
    if s.kind != "gross_up" && s.kind != "set_aside" {
        return invalid(format!(
            "{:?} is not a kind of virtual transaction.",
            s.kind
        ));
    }
    if s.amount.0 <= 0 {
        return invalid("The monthly amount must be more than zero.");
    }
    if !(1..=28).contains(&s.day) {
        return invalid("The day must be from 1 to 28.");
    }
    check_month(&s.start_month)?;
    if let Some(end) = &s.end_month {
        check_month(end)?;
        if end < &s.start_month {
            return invalid("The last month is before the first.");
        }
    }
    if s.kind == "gross_up" && s.income_category_id.is_none() {
        return invalid("Pick the income category to add the amount back to.");
    }
    Ok(())
}

impl Vault {
    pub fn virtual_schedules(&self) -> Result<Vec<VirtualScheduleRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT v.id, v.name, v.kind, v.amount_cents, v.day, v.start_month, v.end_month,
                    v.category_id, v.income_category_id,
                    COALESCE((SELECT -sum(amount_cents) FROM virtual_ledger
                              WHERE schedule_id = v.id AND role = 'charge'), 0),
                    COALESCE((SELECT sum(amount_cents) FROM virtual_ledger
                              WHERE schedule_id = v.id AND role = 'paid'), 0)
             FROM virtual_schedules v ORDER BY v.name, v.id",
        )?;
        let rows = stmt
            .query_map([], |r| {
                let charged: i64 = r.get(9)?;
                let paid: i64 = r.get(10)?;
                Ok(VirtualScheduleRow {
                    schedule: VirtualSchedule {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        kind: r.get(2)?,
                        amount: Cents(r.get(3)?),
                        day: r.get(4)?,
                        start_month: r.get(5)?,
                        end_month: r.get(6)?,
                        category_id: r.get(7)?,
                        income_category_id: r.get(8)?,
                    },
                    charged: Cents(charged),
                    paid: Cents(paid),
                    reserve: Cents(charged - paid),
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Adds a schedule (`id` 0) or replaces one; returns its id.
    pub fn save_virtual_schedule(&mut self, s: VirtualSchedule) -> Result<i64> {
        check(&s)?;
        let name = s.name.trim();
        let income = if s.kind == "gross_up" {
            s.income_category_id
        } else {
            None
        };
        if s.id == 0 {
            self.conn.execute(
                "INSERT INTO virtual_schedules
                 (name, kind, amount_cents, day, start_month, end_month, category_id, income_category_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![name, s.kind, s.amount.0, s.day, s.start_month, s.end_month, s.category_id, income],
            )?;
            Ok(self.conn.last_insert_rowid())
        } else {
            let changed = self.conn.execute(
                "UPDATE virtual_schedules SET name = ?2, kind = ?3, amount_cents = ?4, day = ?5,
                    start_month = ?6, end_month = ?7, category_id = ?8, income_category_id = ?9
                 WHERE id = ?1",
                params![
                    s.id,
                    name,
                    s.kind,
                    s.amount.0,
                    s.day,
                    s.start_month,
                    s.end_month,
                    s.category_id,
                    income
                ],
            )?;
            if changed == 0 {
                return invalid("That virtual transaction no longer exists.");
            }
            Ok(s.id)
        }
    }

    pub fn delete_virtual_schedule(&mut self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM virtual_schedules WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Virtual entries dated `from` through `to`, optionally only those in
    /// a category or its children, newest first.
    pub fn virtual_entries(
        &self,
        from: &str,
        to: &str,
        category_id: Option<i64>,
    ) -> Result<Vec<VirtualEntry>> {
        crate::check_date(from)?;
        crate::check_date(to)?;
        let mut stmt = self.conn.prepare(
            "SELECT l.schedule_id, v.name, l.date, l.category_id,
                    CASE WHEN p.name IS NULL THEN c.name ELSE p.name || ' / ' || c.name END,
                    l.amount_cents, l.role
             FROM virtual_ledger l
             JOIN virtual_schedules v ON v.id = l.schedule_id
             LEFT JOIN categories c ON c.id = l.category_id
             LEFT JOIN categories p ON p.id = c.parent_id
             WHERE l.date BETWEEN ?1 AND ?2
               AND (?3 IS NULL OR l.category_id = ?3 OR c.parent_id = ?3)
             ORDER BY l.date DESC, v.name, l.role",
        )?;
        let rows = stmt
            .query_map(params![from, to, category_id], |r| {
                Ok(VirtualEntry {
                    schedule_id: r.get(0)?,
                    name: r.get(1)?,
                    date: r.get(2)?,
                    category_id: r.get(3)?,
                    category: r.get(4)?,
                    amount: Cents(r.get(5)?),
                    role: r.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }
}
