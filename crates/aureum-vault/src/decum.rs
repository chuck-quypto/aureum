//! The two budgets. The everyday budget is paid by recurring income: Social
//! Security, pensions, deferred-comp payouts and bank interest. The Decum
//! budget is a yearly amount, set in January, paid from savings and
//! investments and spent on named projects. A transaction counts as Decum
//! because of what pays for it, so the owner assigns it to a project.
//!
//! When everyday spending runs past recurring income, the gap is borrowed
//! from Decum, and later months that come in under income pay it back.
//! Decum left unspent is simply not drawn.

use crate::{Result, Vault, check_month, invalid};
use aureum_core::Cents;
use aureum_core::retirement::{Bucket, Plan};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

pub const SCHEMA: &str = r#"
ALTER TABLE categories ADD COLUMN recurring INTEGER CHECK (recurring IN (0, 1));
CREATE TABLE decum_projects (
    id            INTEGER PRIMARY KEY,
    year          INTEGER NOT NULL,
    name          TEXT NOT NULL,
    planned_cents INTEGER NOT NULL DEFAULT 0 CHECK (planned_cents >= 0),
    status        TEXT NOT NULL DEFAULT 'idea' CHECK (status IN ('idea', 'committed', 'done')),
    UNIQUE (year, name)
);
ALTER TABLE transactions ADD COLUMN decum_project_id INTEGER
    REFERENCES decum_projects(id) ON DELETE SET NULL;
"#;

/// Version 9: money set aside for Decum by hand, such as excess cash in
/// checking given to the year's projects. Withdrawals from investment
/// accounts are found in the transactions instead.
pub const FUNDING_SCHEMA: &str = r#"
CREATE TABLE decum_funding (
    id           INTEGER PRIMARY KEY,
    year         INTEGER NOT NULL,
    date         TEXT NOT NULL,
    amount_cents INTEGER NOT NULL CHECK (amount_cents > 0),
    source       TEXT NOT NULL,
    note         TEXT
);
"#;

/// Meta key for the Decum floor and ceiling.
const LIMITS: &str = "decum_limits";

/// The least and most a year's Decum budget may be, in dollars of the
/// year it is set.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct DecumLimits {
    pub floor: Option<Cents>,
    pub ceiling: Option<Cents>,
}

/// Money that funds a year's Decum: a withdrawal from an investment
/// account to the bank, found in the transactions, or cash set aside by hand.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DecumFunding {
    /// The hand-entered row's id; none for a withdrawal found in the transactions.
    #[serde(default)]
    pub id: Option<i64>,
    #[serde(default)]
    pub transaction_id: Option<i64>,
    #[serde(default)]
    pub year: i32,
    pub date: String,
    pub amount: Cents,
    /// `draw` or `set_aside`.
    #[serde(default)]
    pub kind: String,
    /// Where it came from, such as "Vanguard brokerage to 360 Checking".
    pub source: String,
    #[serde(default)]
    pub note: Option<String>,
}

/// Income category names that are not recurring income: money that comes
/// once, or gives back money already spent.
const OTHER_INCOME_WORDS: [&str; 10] = [
    "refund",
    "reimburs",
    "rebate",
    "gift",
    "cash back",
    "cashback",
    "claim",
    "inherit",
    "sale",
    "winning",
];

/// Whether an income category is recurring when the owner hasn't said.
pub fn recurring_by_name(parent: Option<&str>, name: &str) -> bool {
    let text = format!("{} {name}", parent.unwrap_or("")).to_lowercase();
    !OTHER_INCOME_WORDS.iter().any(|w| text.contains(w))
}

/// SQL for "this income category is recurring", given the category as `c`
/// and its parent as `p`: the category's own setting, then its parent's,
/// then its name.
pub(crate) fn recurring_sql() -> String {
    let words = OTHER_INCOME_WORDS
        .iter()
        .map(|w| format!("lower(COALESCE(p.name, '') || ' ' || c.name) LIKE '%{w}%'"))
        .collect::<Vec<_>>()
        .join(" OR ");
    format!("COALESCE(c.recurring, p.recurring, CASE WHEN {words} THEN 0 ELSE 1 END)")
}

/// SQL for "this income category is interest or dividends", given `c` and `p`.
fn interest_sql() -> &'static str {
    "(lower(COALESCE(p.name, '') || ' ' || c.name) LIKE '%interest%' \
      OR lower(COALESCE(p.name, '') || ' ' || c.name) LIKE '%dividend%')"
}

/// SQL for "this ledger row is recurring income", given the category `c`,
/// its parent `p`, the transaction `t` (NULL for a virtual row) and the
/// account `ra`. Once the owner has set up any income stream, a real
/// deposit is recurring only when a stream placed it or it is interest in
/// an account whose interest pays the everyday budget; before that, and
/// for virtual rows (a Medicare gross-up), the category decides.
pub(crate) fn recurring_row_sql() -> String {
    format!(
        "CASE WHEN t.id IS NOT NULL AND EXISTS (SELECT 1 FROM income_streams)
              THEN (t.income_stream_id IS NOT NULL
                    OR (COALESCE(ra.everyday_interest, 0) = 1 AND {}))
              ELSE {} END",
        interest_sql(),
        recurring_sql()
    )
}

/// SQL for "this ledger row is an investment return": income in a brokerage
/// or retirement account, and, once income streams are set up, interest
/// and dividends in any account whose interest doesn't pay the everyday
/// budget. Same aliases as [`recurring_row_sql`].
pub(crate) fn portfolio_return_sql() -> String {
    format!(
        "(COALESCE(ra.kind, '') IN ('brokerage', 'retirement')
          OR (t.id IS NOT NULL AND t.income_stream_id IS NULL AND EXISTS (SELECT 1 FROM income_streams)
              AND COALESCE(ra.everyday_interest, 0) = 0 AND {}))",
        interest_sql()
    )
}

const STATUSES: [&str; 3] = ["idea", "committed", "done"];

/// The mid-year tripwire: investments this far below January's.
const TRIPWIRE: f64 = 0.20;

/// One year of the Decum history.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DecumYear {
    pub year: i32,
    pub budget: Option<Cents>,
    pub budget_from: String,
    /// The Decum rate saved with the year's January review.
    pub rate: Option<f64>,
    pub spent: Cents,
    pub funded: Cents,
    /// Everyday overruns borrowed from Decum in the year, less repayments.
    pub net_borrowed: Cents,
    /// Budget left over: for a finished year what went unused, for the year
    /// still running what is likely to.
    pub unused: Option<Cents>,
    pub projects: usize,
    pub finished: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DecumProject {
    #[serde(default)]
    pub id: i64,
    pub year: i32,
    pub name: String,
    pub planned: Cents,
    /// `idea`, `committed` or `done`.
    pub status: String,
    /// Spent so far by the transactions assigned to it, as a positive amount.
    #[serde(default)]
    pub spent: Cents,
    #[serde(default)]
    pub transactions: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DecumTransaction {
    pub transaction_id: i64,
    pub date: String,
    pub description: String,
    pub category: String,
    pub account: String,
    /// Spent, as a positive amount.
    pub amount: Cents,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DecumMonth {
    pub month: String,
    pub recurring_income: Cents,
    pub other_income: Cents,
    pub everyday: Cents,
    pub decum: Cents,
    /// Everyday spending past recurring income, borrowed from Decum.
    pub borrowed: Cents,
    /// Everyday coming in under income, paying back what was borrowed.
    pub repaid: Cents,
    /// Owed to Decum at the end of the month.
    pub loan_balance: Cents,
    /// False for the month still running, which the loan leaves out
    /// because some income hasn't landed yet.
    pub complete: bool,
}

/// What the active retirement plan says the portfolio pays for in a year.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PlanDecum {
    pub plan_id: i64,
    pub plan_name: String,
    pub year: i32,
    /// The plan's investment accounts (not cash) when the year begins.
    pub portfolio: Cents,
    /// The plan's spending for the year, Medicare premiums included.
    pub spending: Cents,
    /// Social Security, pensions and payouts in the plan for the year.
    pub income: Cents,
    /// `spending - income`, not below zero: what the plan leaves to spend
    /// from the portfolio, which is the Decum budget it implies.
    pub decum: Cents,
    /// Income tax and Medicare surcharges for the year.
    pub tax: Cents,
    /// Decum and tax over income past tax: what the portfolio pays out.
    pub from_portfolio: Cents,
    /// The Decum rate: `decum` over `portfolio`, in percent.
    pub rate_percent: Option<f64>,
    /// The plan sets everyday and Decum apart.
    pub split: bool,
    pub explanation: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TwoBudgets {
    pub year: i32,
    pub months: Vec<DecumMonth>,
    pub recurring_income: Cents,
    pub other_income: Cents,
    pub everyday: Cents,
    /// `recurring_income - everyday`.
    pub everyday_left: Cents,
    /// The last complete month the everyday totals run through; none early
    /// in January.
    pub through: Option<String>,
    /// Owed to Decum when the year began.
    pub loan_start: Cents,
    pub borrowed: Cents,
    pub repaid: Cents,
    pub loan_balance: Cents,
    /// The year's Decum budget: the January review's, or the projects'
    /// planned amounts added up when no review was saved.
    pub budget: Option<Cents>,
    /// `january_review`, `projects` or `none`.
    pub budget_from: String,
    /// Decum spending in the year.
    pub spent: Cents,
    /// The part of `spent` not assigned to a project.
    pub not_in_projects: Cents,
    /// `budget - spent - borrowed + repaid`.
    pub left: Option<Cents>,
    /// What the year looks like ending at: done projects as spent, the others
    /// at the larger of planned and spent, plus spending not in a project.
    pub expected: Cents,
    /// `budget - expected - borrowed + repaid`, when there is a budget.
    pub likely_unspent: Option<Cents>,
    pub likely_unspent_percent: Option<f64>,
    /// What the active plan says for the year.
    pub plan: Option<PlanDecum>,
    /// Withdrawals and cash set aside for the year, oldest first.
    pub funding: Vec<DecumFunding>,
    /// The funding added up.
    pub funded: Cents,
    pub projects: Vec<DecumProject>,
    /// Decum spending in the year that isn't in a project yet.
    pub unassigned: Vec<DecumTransaction>,
    pub notes: Vec<String>,
}

/// `part` over `whole` in percent, to two places; none without a whole.
pub(crate) fn rate(part: i64, whole: i64) -> Option<f64> {
    (whole > 0).then(|| (part as f64 / whole as f64 * 10_000.0).round() / 100.0)
}

/// Whole dollars with thousands separators, such as `$12,500`.
pub(crate) fn usd(c: i64) -> String {
    let d = (c as f64 / 100.0).round() as i64;
    let digits = d.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    format!("{}${out}", if d < 0 { "-" } else { "" })
}

impl Vault {
    /// Sets an income category recurring (`Some(true)`), other
    /// (`Some(false)`), or back to its parent's or its name's (`None`).
    pub fn set_category_recurring(
        &mut self,
        category_id: i64,
        recurring: Option<bool>,
    ) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE categories SET recurring = ?2 WHERE id = ?1 AND kind = 'income'",
            params![category_id, recurring],
        )?;
        if changed == 0 {
            return invalid("Only income categories are recurring or not.");
        }
        Ok(())
    }

    pub fn decum_projects(&self, year: i32) -> Result<Vec<DecumProject>> {
        let mut stmt = self.conn.prepare(
            "SELECT d.id, d.year, d.name, d.planned_cents, d.status,
                    COALESCE((SELECT -sum(l.amount_cents)
                              FROM bank_ledger l
                              JOIN transactions t ON t.id = l.transaction_id
                              JOIN categories c ON c.id = l.category_id AND c.kind = 'expense'
                              WHERE t.decum_project_id = d.id), 0),
                    (SELECT count(*) FROM transactions t WHERE t.decum_project_id = d.id)
             FROM decum_projects d WHERE d.year = ?1
             ORDER BY d.id",
        )?;
        let rows = stmt.query_map([year], |r| {
            Ok(DecumProject {
                id: r.get(0)?,
                year: r.get(1)?,
                name: r.get(2)?,
                planned: Cents(r.get(3)?),
                status: r.get(4)?,
                spent: Cents(r.get(5)?),
                transactions: r.get::<_, i64>(6)? as usize,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Adds a project (id 0) or changes one. Returns its id.
    pub fn save_decum_project(&mut self, p: &DecumProject) -> Result<i64> {
        let name = p.name.trim();
        if name.is_empty() {
            return invalid("A project needs a name.");
        }
        if !(1900..=2200).contains(&p.year) {
            return invalid("That isn't a year.");
        }
        if p.planned.0 < 0 {
            return invalid("A planned amount can't be negative.");
        }
        if !STATUSES.contains(&p.status.as_str()) {
            return invalid("A project is an idea, committed or done.");
        }
        let taken: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM decum_projects WHERE year = ?1 AND lower(name) = lower(?2) AND id != ?3",
                params![p.year, name, p.id],
                |r| r.get(0),
            )
            .optional()?;
        if taken.is_some() {
            return invalid(format!("{} already has a project called {name:?}.", p.year));
        }
        if p.id == 0 {
            self.conn.execute(
                "INSERT INTO decum_projects (year, name, planned_cents, status) VALUES (?1, ?2, ?3, ?4)",
                params![p.year, name, p.planned.0, p.status],
            )?;
            Ok(self.conn.last_insert_rowid())
        } else {
            let changed = self.conn.execute(
                "UPDATE decum_projects SET year = ?2, name = ?3, planned_cents = ?4, status = ?5 WHERE id = ?1",
                params![p.id, p.year, name, p.planned.0, p.status],
            )?;
            if changed == 0 {
                return invalid("That project no longer exists.");
            }
            Ok(p.id)
        }
    }

    /// Removes a project. Its transactions stay Decum, unassigned.
    pub fn delete_decum_project(&mut self, id: i64) -> Result<()> {
        let tx = self.tx()?;
        tx.execute(
            "UPDATE transactions SET decum_project_id = NULL WHERE decum_project_id = ?1",
            [id],
        )?;
        tx.execute("DELETE FROM decum_projects WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    /// Assigns a transaction to a project, which makes it Decum, or takes it
    /// out of its project (`None`), leaving it Decum.
    pub fn set_transaction_decum_project(
        &mut self,
        transaction_id: i64,
        project_id: Option<i64>,
    ) -> Result<()> {
        if let Some(p) = project_id {
            let exists: Option<i64> = self
                .conn
                .query_row("SELECT id FROM decum_projects WHERE id = ?1", [p], |r| {
                    r.get(0)
                })
                .optional()?;
            if exists.is_none() {
                return invalid("That project no longer exists.");
            }
        }
        let changed = self.conn.execute(
            "UPDATE transactions SET decum_project_id = ?2,
                    big_ticket = CASE WHEN ?2 IS NULL THEN big_ticket ELSE 1 END
             WHERE id = ?1",
            params![transaction_id, project_id],
        )?;
        if changed == 0 {
            return invalid("That transaction no longer exists.");
        }
        Ok(())
    }

    /// The first year the two budgets were used: the earliest year with a
    /// project or a saved January review.
    fn two_budget_start(&self) -> Result<Option<i32>> {
        let projects: Option<i32> =
            self.conn
                .query_row("SELECT min(year) FROM decum_projects", [], |r| r.get(0))?;
        let reviews: Option<i32> = self.conn.query_row(
            "SELECT min(CAST(substr(key, 16) AS INTEGER)) FROM meta WHERE key LIKE 'january_review:%'",
            [],
            |r| r.get(0),
        )?;
        Ok(match (projects, reviews) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        })
    }

    /// Both budgets for `year`, through `today`'s month when the year is
    /// still running.
    pub fn two_budgets(&self, year: i32, today: &str) -> Result<TwoBudgets> {
        crate::check_date(today)?;
        if !(1900..=2200).contains(&year) {
            return invalid("That isn't a year.");
        }
        let this_month = today[..7].to_owned();
        let first = format!("{year}-01");
        if this_month < first {
            return invalid(format!("{year} hasn't started yet."));
        }
        let last = format!("{year}-12").min(this_month.clone());
        check_month(&last)?;
        let mut notes = Vec::new();

        // The loan runs from the first year the budgets were used; months
        // before any history, with nothing in or out, are skipped.
        let start = self.two_budget_start()?.unwrap_or(year).min(year);
        let mut balance = 0i64;
        let step = |balance: &mut i64, income: i64, everyday: i64| -> (i64, i64) {
            if income == 0 && everyday == 0 {
                return (0, 0);
            }
            let gap = everyday - income;
            if gap > 0 {
                *balance += gap;
                (gap, 0)
            } else {
                let repay = (-gap).min(*balance);
                *balance -= repay;
                (0, repay)
            }
        };
        if start < year {
            let before = self.tier_report(&format!("{start}-01"), &format!("{}-12", year - 1))?;
            for m in &before.months {
                step(&mut balance, m.recurring_income.0, m.everyday.0);
            }
        }
        let loan_start = balance;

        let report = self.tier_report(&first, &last)?;
        let (mut borrowed, mut repaid) = (0i64, 0i64);
        let months: Vec<DecumMonth> = report
            .months
            .iter()
            .map(|m| {
                let complete = m.month < this_month;
                let (b, r) = if complete {
                    step(&mut balance, m.recurring_income.0, m.everyday.0)
                } else {
                    (0, 0)
                };
                borrowed += b;
                repaid += r;
                DecumMonth {
                    month: m.month.clone(),
                    recurring_income: m.recurring_income,
                    other_income: m.other_income,
                    everyday: m.everyday,
                    decum: m.big_ticket,
                    borrowed: Cents(b),
                    repaid: Cents(r),
                    loan_balance: Cents(balance),
                    complete,
                }
            })
            .collect();

        let projects = self.decum_projects(year)?;
        let unassigned =
            self.unassigned_decum(&format!("{year}-01-01"), &crate::month_end(&last))?;
        let not_in_projects: i64 = self.conn.query_row(
            "SELECT COALESCE(-sum(l.amount_cents), 0)
             FROM (SELECT transaction_id, date, category_id, amount_cents FROM bank_ledger
                   UNION ALL
                   SELECT transaction_id, date, category_id, amount_cents FROM virtual_ledger) l
             JOIN categories c ON c.id = l.category_id AND c.kind = 'expense'
             LEFT JOIN categories p ON p.id = c.parent_id
             LEFT JOIN transactions t ON t.id = l.transaction_id
             WHERE l.date BETWEEN ?1 AND ?2
               AND t.decum_project_id IS NULL
               AND COALESCE(t.big_ticket, CASE COALESCE(c.tier, p.tier) WHEN 'big_ticket' THEN 1 ELSE 0 END) = 1",
            params![format!("{year}-01-01"), crate::month_end(&last)],
            |r| r.get(0),
        )?;

        let saved = self.review_targets(year)?;
        let saved_rate = saved.as_ref().and_then(|t| t.decum_rate);
        let planned: i64 = projects.iter().map(|p| p.planned.0).sum();
        let (budget, budget_from) = match saved {
            Some(t) => (Some(t.big_ticket_yearly.0), "january_review"),
            None if planned > 0 => (Some(planned), "projects"),
            None => (None, "none"),
        };
        if budget_from == "projects" {
            notes.push(format!(
                "No January review was saved for {year}, so the Decum budget is the projects' planned amounts added up."
            ));
        }
        let spent = report.total.big_ticket.0;
        let net_loan = borrowed - repaid;
        let expected: i64 = projects
            .iter()
            .map(|p| {
                if p.status == "done" {
                    p.spent.0
                } else {
                    p.planned.0.max(p.spent.0)
                }
            })
            .sum::<i64>()
            + not_in_projects;
        let left = budget.map(|b| b - spent - net_loan);
        let likely_unspent = budget.map(|b| b - expected - net_loan);
        let likely_unspent_percent = budget
            .zip(likely_unspent)
            .filter(|(b, _)| *b > 0)
            .map(|(b, u)| (u as f64 / b as f64 * 1000.0).round() / 10.0);
        if let (Some(u), Some(p)) = (likely_unspent, likely_unspent_percent)
            && budget_from == "january_review"
            && p >= 10.0
        {
            notes.push(format!(
                "On the projects planned, about {} ({p}%) of the {year} Decum budget would go unspent. Unspent Decum stays invested; plan another project if you mean to use it.",
                usd(u)
            ));
        }
        if net_loan > 0 {
            notes.push(format!(
                "Everyday spending has run {} past recurring income this year, borrowed from Decum.",
                usd(net_loan)
            ));
        }
        // Everyday past income three complete months running.
        let complete: Vec<&DecumMonth> = months.iter().filter(|m| m.complete).collect();
        if complete.len() >= 3
            && complete[complete.len() - 3..]
                .iter()
                .all(|m| m.borrowed.0 > 0)
        {
            notes.push(
                "Everyday spending has run past recurring income three months running. Each month's gap is borrowed from Decum; check the everyday budget."
                    .into(),
            );
        }
        // The mid-year tripwire: the portfolio down a fifth since January.
        if year.to_string() == today[..4]
            && let (Some(b), Some(r)) = (budget, saved_rate)
            && r > 0.0
            && let Some(plan) = self.active_retirement_plan()?
        {
            let jan = (b as f64 / (r / 100.0)).round() as i64;
            let now = self.invested_portfolio(&plan.plan)?.0;
            let uncommitted: i64 = projects
                .iter()
                .filter(|p| p.status == "idea")
                .map(|p| (p.planned.0 - p.spent.0).max(0))
                .sum();
            if jan > 0 && (now as f64) < jan as f64 * (1.0 - TRIPWIRE) {
                let down = ((1.0 - now as f64 / jan as f64) * 100.0).round();
                notes.push(if uncommitted > 0 {
                    format!(
                        "Investments are down {down}% since January. {} of this year's Decum is in projects not yet committed; you could defer some of it.",
                        usd(uncommitted)
                    )
                } else {
                    format!("Investments are down {down}% since January. Every project this year is already committed or done.")
                });
            }
        }
        if !unassigned.is_empty() {
            notes.push(format!(
                "{} Decum transaction{} not in a project yet.",
                unassigned.len(),
                if unassigned.len() == 1 {
                    " is"
                } else {
                    "s are"
                }
            ));
        }

        let funding = self.decum_funding(year)?;
        // The everyday totals count complete months only: a month under way
        // has most of its spending but not yet all of its income.
        let done: Vec<&crate::tiers::TierMonth> = report
            .months
            .iter()
            .filter(|m| m.month < this_month)
            .collect();
        let sum =
            |f: fn(&crate::tiers::TierMonth) -> Cents| Cents(done.iter().map(|m| f(m).0).sum());
        let recurring_income = sum(|m| m.recurring_income);
        let everyday = sum(|m| m.everyday);
        Ok(TwoBudgets {
            year,
            months,
            recurring_income,
            other_income: sum(|m| m.other_income),
            everyday,
            everyday_left: Cents(recurring_income.0 - everyday.0),
            through: done.last().map(|m| m.month.clone()),
            loan_start: Cents(loan_start),
            borrowed: Cents(borrowed),
            repaid: Cents(repaid),
            loan_balance: Cents(balance),
            budget: budget.map(Cents),
            budget_from: budget_from.to_owned(),
            spent: Cents(spent),
            not_in_projects: Cents(not_in_projects),
            left: left.map(Cents),
            expected: Cents(expected),
            likely_unspent: likely_unspent.map(Cents),
            likely_unspent_percent,
            plan: self.plan_decum(year, &mut notes)?,
            funded: Cents(funding.iter().map(|f| f.amount.0).sum()),
            funding,
            projects,
            unassigned,
            notes,
        })
    }

    pub fn decum_limits(&self) -> Result<DecumLimits> {
        Ok(self
            .meta_get(LIMITS)?
            .and_then(|j| serde_json::from_str(&j).ok())
            .unwrap_or_default())
    }

    pub fn save_decum_limits(&mut self, limits: &DecumLimits) -> Result<()> {
        if limits.floor.is_some_and(|c| c.0 < 0) || limits.ceiling.is_some_and(|c| c.0 < 0) {
            return invalid("A floor or ceiling can't be negative.");
        }
        if let (Some(f), Some(c)) = (limits.floor, limits.ceiling)
            && f.0 > c.0
        {
            return invalid("The floor is above the ceiling.");
        }
        let json =
            serde_json::to_string(limits).map_err(|e| crate::Error::Invalid(e.to_string()))?;
        self.meta_set(LIMITS, &json)
    }

    /// Withdrawals from investment accounts that landed in checking or
    /// savings within a week for the same amount, and the cash set aside by
    /// hand, in `year`.
    pub fn decum_funding(&self, year: i32) -> Result<Vec<DecumFunding>> {
        let (from, to) = (format!("{year}-01-01"), format!("{year}-12-31"));
        let mut out: Vec<DecumFunding> = self
            .conn
            .prepare(
                "SELECT t.id, t.date, -t.amount_cents, a.name || ' to ' || min(b.name)
                 FROM transactions t
                 JOIN accounts a ON a.id = t.account_id AND a.kind IN ('brokerage', 'retirement')
                 JOIN categories c ON c.id = t.category_id AND c.kind = 'transfer'
                 JOIN transactions d ON d.amount_cents = -t.amount_cents
                      AND abs(julianday(d.date) - julianday(t.date)) <= 7
                 JOIN accounts b ON b.id = d.account_id AND b.kind IN ('checking', 'savings')
                 WHERE t.amount_cents < 0 AND t.date BETWEEN ?1 AND ?2
                 GROUP BY t.id",
            )?
            .query_map(params![from, to], |r| {
                Ok(DecumFunding {
                    id: None,
                    transaction_id: Some(r.get(0)?),
                    year,
                    date: r.get(1)?,
                    amount: Cents(r.get(2)?),
                    kind: "draw".into(),
                    source: r.get(3)?,
                    note: None,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        let manual: Vec<DecumFunding> = self
            .conn
            .prepare(
                "SELECT id, date, amount_cents, source, note FROM decum_funding WHERE year = ?1",
            )?
            .query_map([year], |r| {
                Ok(DecumFunding {
                    id: Some(r.get(0)?),
                    transaction_id: None,
                    year,
                    date: r.get(1)?,
                    amount: Cents(r.get(2)?),
                    kind: "set_aside".into(),
                    source: r.get(3)?,
                    note: r.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        out.extend(manual);
        out.sort_by(|a, b| a.date.cmp(&b.date));
        Ok(out)
    }

    /// Records cash set aside for a year's Decum (no id), or changes one.
    pub fn save_decum_funding(&mut self, f: &DecumFunding) -> Result<i64> {
        crate::check_date(&f.date)?;
        if f.amount.0 <= 0 {
            return invalid("Enter the amount set aside.");
        }
        let source = f.source.trim();
        if source.is_empty() {
            return invalid("Say where the money came from, such as 360 Checking.");
        }
        let year: i32 = if f.year == 0 {
            f.date[..4].parse().unwrap_or(0)
        } else {
            f.year
        };
        let note = f.note.as_deref().map(str::trim).filter(|n| !n.is_empty());
        match f.id {
            None => {
                self.conn.execute(
                    "INSERT INTO decum_funding (year, date, amount_cents, source, note) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![year, f.date, f.amount.0, source, note],
                )?;
                Ok(self.conn.last_insert_rowid())
            }
            Some(id) => {
                let n = self.conn.execute(
                    "UPDATE decum_funding SET year = ?2, date = ?3, amount_cents = ?4, source = ?5, note = ?6 WHERE id = ?1",
                    params![id, year, f.date, f.amount.0, source, note],
                )?;
                if n == 0 {
                    return invalid("That entry no longer exists.");
                }
                Ok(id)
            }
        }
    }

    pub fn delete_decum_funding(&mut self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM decum_funding WHERE id = ?1", [id])?;
        Ok(())
    }

    /// The plan's investment accounts today, leaving out cash.
    pub(crate) fn invested_portfolio(&self, plan: &Plan) -> Result<Cents> {
        let balances = self.latest_balances()?;
        Ok(Cents(
            plan.accounts
                .iter()
                .filter(|a| a.bucket != Bucket::Cash)
                .filter_map(|a| balances.get(&a.account_id))
                .map(|c| c.0)
                .sum(),
        ))
    }

    /// What the active plan says the portfolio pays for in `year`. None,
    /// with a note, when there is no saved plan or it doesn't cover the year.
    pub fn plan_decum(&self, year: i32, notes: &mut Vec<String>) -> Result<Option<PlanDecum>> {
        let Some(record) = self.active_retirement_plan()? else {
            notes.push("No retirement plan is saved, so there is no plan figure for Decum. Save one on the Retirement page and make it active.".into());
            return Ok(None);
        };
        let projection = match self.retirement_projection(&record.plan) {
            Ok(p) => p,
            Err(e) => {
                notes.push(format!("The active plan can't be run: {e}"));
                return Ok(None);
            }
        };
        let Some(i) = projection.years.iter().position(|y| y.year == year) else {
            notes.push(format!(
                "The active plan \"{}\" doesn't cover {year}.",
                record.plan.name
            ));
            return Ok(None);
        };
        let row = &projection.years[i];
        // Investments only: checking, savings and cash pay neither budget.
        let portfolio = if i == 0 {
            self.invested_portfolio(&record.plan)?.0
        } else {
            projection.years[i - 1]
                .ending
                .iter()
                .filter(|(b, _)| **b != Bucket::Cash)
                .map(|(_, c)| c.0)
                .sum()
        };
        let spending = row.spending.0 + row.medicare.0;
        let income = row.social_security.0 + row.other_income.0;
        let tax = row.income_tax.0 + row.irmaa.0;
        let split = record.plan.two_budgets.is_some();
        // A plan with two budgets says its Decum outright; otherwise it is
        // what spending leaves after income.
        let decum = if split {
            row.decum.0.max(row.projects.0)
        } else {
            (spending - income).max(0)
        };
        let from_portfolio = (spending + tax - income).max(0);
        let rate_percent = rate(decum, portfolio);
        let explanation = match rate_percent {
            Some(r) if split => format!(
                "The plan \"{}\" budgets {} of everyday spending in {year} and {} of Decum{}: {r}% of the {} invested when the year begins. With {} of income and {} of tax, the portfolio pays out {} in all.",
                record.plan.name,
                usd(row.everyday.0),
                usd(decum),
                if row.projects.0 > row.decum.0 {
                    ", raised to cover the projects planned for the year"
                } else {
                    ""
                },
                usd(portfolio),
                usd(income),
                usd(tax),
                usd(from_portfolio)
            ),
            Some(r) => format!(
                "The plan \"{}\" spends {} in {year} against {} of income, so {} is left to spend as Decum: {r}% of the {} invested when the year begins. Tax for the year comes to {}, so the portfolio pays out {} in all. Give the plan two budgets to set everyday and Decum apart.",
                record.plan.name,
                usd(spending),
                usd(income),
                usd(decum),
                usd(portfolio),
                usd(tax),
                usd(from_portfolio)
            ),
            None => format!(
                "The plan \"{}\" has no portfolio balance to measure a rate against.",
                record.plan.name
            ),
        };
        Ok(Some(PlanDecum {
            plan_id: record.id,
            plan_name: record.plan.name.clone(),
            year,
            portfolio: Cents(portfolio),
            spending: Cents(spending),
            income: Cents(income),
            decum: Cents(decum),
            tax: Cents(tax),
            from_portfolio: Cents(from_portfolio),
            rate_percent,
            split,
            explanation,
        }))
    }

    /// Each year since the two budgets were first used, oldest first.
    pub fn decum_history(&self, today: &str) -> Result<Vec<DecumYear>> {
        crate::check_date(today)?;
        let this: i32 = today[..4].parse().unwrap_or(0);
        let start = self.two_budget_start()?.unwrap_or(this).min(this);
        let mut out = Vec::new();
        for year in start..=this {
            let b = self.two_budgets(year, today)?;
            let finished = year < this;
            out.push(DecumYear {
                year,
                budget: b.budget,
                budget_from: b.budget_from,
                rate: self.review_targets(year)?.and_then(|t| t.decum_rate),
                spent: b.spent,
                funded: b.funded,
                net_borrowed: Cents(b.borrowed.0 - b.repaid.0),
                unused: if finished { b.left } else { b.likely_unspent },
                projects: b.projects.len(),
                finished,
            });
        }
        Ok(out)
    }

    /// Decum transactions between `from` and `to` that aren't in a project,
    /// largest first.
    fn unassigned_decum(&self, from: &str, to: &str) -> Result<Vec<DecumTransaction>> {
        let mut stmt = self.conn.prepare(
            "SELECT t.id, t.date, COALESCE(t.merchant, t.description),
                    CASE WHEN p.name IS NULL THEN c.name ELSE p.name || ' / ' || c.name END,
                    a.name, -t.amount_cents
             FROM transactions t
             JOIN accounts a ON a.id = t.account_id AND a.kind != 'income_stream'
             JOIN categories c ON c.id = t.category_id AND c.kind = 'expense'
             LEFT JOIN categories p ON p.id = c.parent_id
             WHERE COALESCE(t.budget_date, t.date) BETWEEN ?1 AND ?2
               AND t.decum_project_id IS NULL AND t.amount_cents < 0
               AND COALESCE(t.big_ticket, CASE COALESCE(c.tier, p.tier) WHEN 'big_ticket' THEN 1 ELSE 0 END) = 1
             ORDER BY -t.amount_cents DESC",
        )?;
        let rows = stmt.query_map(params![from, to], |r| {
            Ok(DecumTransaction {
                transaction_id: r.get(0)?,
                date: r.get(1)?,
                description: r.get(2)?,
                category: r.get(3)?,
                account: r.get(4)?,
                amount: Cents(r.get(5)?),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
#[allow(clippy::inconsistent_digit_grouping)]
mod tests {
    use super::*;

    #[test]
    fn refunds_and_gifts_are_not_recurring() {
        assert!(recurring_by_name(Some("Income"), "Other income"));
        assert!(recurring_by_name(Some("Income"), "Interest and dividends"));
        assert!(!recurring_by_name(Some("Income"), "Refunds"));
        assert!(!recurring_by_name(None, "Gifts received"));
        assert!(!recurring_by_name(Some("Income"), "Insurance claim"));
    }

    #[test]
    fn dollars() {
        assert_eq!(usd(1_234_567_89), "$1,234,568");
        assert_eq!(usd(-50_00), "-$50");
    }
}
