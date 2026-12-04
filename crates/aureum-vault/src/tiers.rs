//! Two-tier spending for retirement: everyday living paid from recurring
//! income, and big-ticket items (a car, home improvement, major travel,
//! furniture) paid from the portfolio.

use crate::{Result, Vault, check_month, invalid, month_end};
use aureum_core::Cents;
use rusqlite::params;
use serde::Serialize;

/// Category names that are big-ticket by nature.
const BIG_TICKET_WORDS: [&str; 8] = [
    "improvement",
    "renovation",
    "remodel",
    "furniture",
    "vehicle purchase",
    "car purchase",
    "new car",
    "major travel",
];

/// A single everyday expense at least this large is worth a look.
pub const DEFAULT_BIG_TICKET_THRESHOLD: Cents = Cents(250_000);

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TierMonth {
    pub month: String,
    /// Recurring income deposited to bank accounts (Social Security,
    /// pensions, payouts, interest), plus virtual income such as the
    /// Medicare premium taken out of Social Security.
    pub recurring_income: Cents,
    /// Other income in bank accounts: refunds, gifts and the like.
    pub other_income: Cents,
    /// Dividends and interest that stayed in investment accounts.
    pub invested_income: Cents,
    pub everyday: Cents,
    pub big_ticket: Cents,
    /// `recurring_income - everyday`: what recurring income leaves for
    /// big-ticket items and saving.
    pub left_after_everyday: Cents,
    /// Recurring income over everyday spending, in percent; none without spending.
    pub coverage_percent: Option<f64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TierReport {
    pub months: Vec<TierMonth>,
    /// The months together.
    pub total: TierMonth,
    /// Across all requested months; absent if the ledger has no categorized activity.
    pub average_monthly_everyday: Option<Cents>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct BigTicketCandidate {
    pub transaction_id: i64,
    pub date: String,
    pub description: String,
    pub category: String,
    pub account: String,
    /// Spent, as a positive amount.
    pub amount: Cents,
    /// Already moved to big-ticket on its own.
    pub moved: bool,
    /// The Decum project it is assigned to.
    pub project_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TierDraft {
    pub category_id: i64,
    pub path: String,
}

fn coverage(income: i64, everyday: i64) -> Option<f64> {
    (everyday > 0).then(|| (income as f64 / everyday as f64 * 1000.0).round() / 10.0)
}

impl Vault {
    pub fn set_category_tier(&mut self, category_id: i64, tier: Option<&str>) -> Result<()> {
        if let Some(t) = tier
            && t != "everyday"
            && t != "big_ticket"
        {
            return invalid("A tier is everyday or big_ticket.");
        }
        let changed = self.conn.execute(
            "UPDATE categories SET tier = ?2 WHERE id = ?1 AND kind = 'expense'",
            params![category_id, tier],
        )?;
        if changed == 0 {
            return invalid("Only spending categories have a tier.");
        }
        Ok(())
    }

    /// Moves one transaction to big-ticket (`Some(true)`), everyday
    /// (`Some(false)`), or back to its category's tier (`None`).
    pub fn set_transaction_big_ticket(
        &mut self,
        transaction_id: i64,
        big_ticket: Option<bool>,
    ) -> Result<()> {
        // Leaving Decum takes it out of its project too.
        let changed = self.conn.execute(
            "UPDATE transactions SET big_ticket = ?2,
                    decum_project_id = CASE WHEN ?2 = 1 THEN decum_project_id END
             WHERE id = ?1",
            params![transaction_id, big_ticket],
        )?;
        if changed == 0 {
            return invalid("That transaction no longer exists.");
        }
        Ok(())
    }

    /// Spending categories whose names say big-ticket and have no tier yet.
    /// With `apply`, they are marked big-ticket.
    pub fn draft_tiers(&mut self, apply: bool) -> Result<Vec<TierDraft>> {
        let drafts: Vec<TierDraft> = self
            .categories()?
            .into_iter()
            .filter(|c| c.kind == "expense" && c.tier.is_none())
            .filter(|c| {
                let name = c.name.to_lowercase();
                BIG_TICKET_WORDS.iter().any(|w| name.contains(w))
            })
            .map(|c| TierDraft {
                category_id: c.id,
                path: c.path,
            })
            .collect();
        if apply {
            for d in &drafts {
                self.set_category_tier(d.category_id, Some("big_ticket"))?;
            }
        }
        Ok(drafts)
    }

    /// Everyday and big-ticket spending against recurring income, by month.
    pub fn tier_report(&self, from_month: &str, to_month: &str) -> Result<TierReport> {
        check_month(from_month)?;
        check_month(to_month)?;
        if from_month > to_month {
            return invalid("The first month is after the last.");
        }
        let mut stmt = self.conn.prepare(&format!(
            "SELECT
                COALESCE(sum(CASE WHEN c.kind = 'income' AND rec AND NOT inv
                             THEN l.amount_cents END), 0),
                COALESCE(sum(CASE WHEN c.kind = 'income' AND NOT rec AND NOT inv
                             THEN l.amount_cents END), 0),
                COALESCE(sum(CASE WHEN c.kind = 'income' AND inv
                             THEN l.amount_cents END), 0),
                sum(CASE WHEN c.kind = 'expense' AND NOT big THEN l.amount_cents ELSE 0 END),
                COALESCE(sum(CASE WHEN c.kind = 'expense' AND big THEN l.amount_cents END), 0)
             FROM (
                SELECT l.*, COALESCE(t.big_ticket,
                         CASE COALESCE(c.tier, p.tier) WHEN 'big_ticket' THEN 1 ELSE 0 END) AS big,
                       {} AS rec, {} AS inv
                -- The ledger, keeping the payment a set-aside reverses, so a
                -- payment moved to big-ticket takes its reversal with it.
                FROM (SELECT transaction_id, account_id, date, category_id, amount_cents FROM bank_ledger
                      UNION ALL
                      SELECT transaction_id, NULL, date, category_id, amount_cents FROM virtual_ledger) l
                JOIN categories c ON c.id = l.category_id
                LEFT JOIN categories p ON p.id = c.parent_id
                LEFT JOIN transactions t ON t.id = l.transaction_id
                LEFT JOIN accounts ra ON ra.id = l.account_id
                WHERE l.date BETWEEN ?1 AND ?2
             ) l
             JOIN categories c ON c.id = l.category_id",
            crate::decum::recurring_row_sql(),
            crate::decum::portfolio_return_sql()
        ))?;
        let mut months = Vec::new();
        let mut m = from_month.to_owned();
        let mut has_activity = false;
        let (mut ti, mut to, mut tv, mut te, mut tb) = (0i64, 0i64, 0i64, 0i64, 0i64);
        while m.as_str() <= to_month {
            let (income, other, invested, everyday, big): (i64, i64, i64, Option<i64>, i64) = stmt
                .query_row(params![format!("{m}-01"), month_end(&m)], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })?;
            has_activity |= everyday.is_some();
            let (everyday, big) = (-everyday.unwrap_or(0), -big);
            ti += income;
            to += other;
            tv += invested;
            te += everyday;
            tb += big;
            months.push(TierMonth {
                month: m.clone(),
                recurring_income: Cents(income),
                other_income: Cents(other),
                invested_income: Cents(invested),
                everyday: Cents(everyday),
                big_ticket: Cents(big),
                left_after_everyday: Cents(income - everyday),
                coverage_percent: coverage(income, everyday),
            });
            m = crate::next_month(&m);
        }
        Ok(TierReport {
            average_monthly_everyday: has_activity.then(|| {
                let count = months.len() as i128;
                let total = i128::from(te);
                Cents(((total + total.signum() * (count / 2)) / count) as i64)
            }),
            total: TierMonth {
                month: format!("{from_month} to {to_month}"),
                recurring_income: Cents(ti),
                other_income: Cents(to),
                invested_income: Cents(tv),
                everyday: Cents(te),
                big_ticket: Cents(tb),
                left_after_everyday: Cents(ti - te),
                coverage_percent: coverage(ti, te),
            },
            months,
        })
    }

    /// Between `from` and `to`, largest first: single everyday expenses of
    /// at least `threshold` that the owner may want to move to big-ticket,
    /// and the expenses already moved there one by one, so a move can be undone.
    pub fn big_ticket_candidates(
        &self,
        from: &str,
        to: &str,
        threshold: Cents,
    ) -> Result<Vec<BigTicketCandidate>> {
        crate::check_date(from)?;
        crate::check_date(to)?;
        let mut stmt = self.conn.prepare(
            "SELECT t.id, t.date, COALESCE(t.merchant, t.description),
                    CASE WHEN p.name IS NULL THEN c.name ELSE p.name || ' / ' || c.name END,
                    a.name, -t.amount_cents, t.big_ticket IS NOT NULL, t.decum_project_id
             FROM transactions t
             JOIN accounts a ON a.id = t.account_id AND a.kind != 'income_stream'
             JOIN categories c ON c.id = t.category_id AND c.kind = 'expense'
             LEFT JOIN categories p ON p.id = c.parent_id
             WHERE t.date >= ?1 AND t.date <= ?2
               AND (t.big_ticket = 1
                    OR (t.big_ticket IS NULL AND -t.amount_cents >= ?3
                        AND COALESCE(c.tier, p.tier, 'everyday') = 'everyday'
                        AND NOT EXISTS (SELECT 1 FROM splits s WHERE s.transaction_id = t.id)))
             ORDER BY -t.amount_cents DESC",
        )?;
        let rows = stmt.query_map(params![from, to, threshold.0], |r| {
            Ok(BigTicketCandidate {
                transaction_id: r.get(0)?,
                date: r.get(1)?,
                description: r.get(2)?,
                category: r.get(3)?,
                account: r.get(4)?,
                amount: Cents(r.get(5)?),
                moved: r.get(6)?,
                project_id: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}
