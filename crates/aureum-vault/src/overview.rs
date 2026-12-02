//! Figures behind the Overview's pictures that no other report gives:
//! where a month's money came from and went, coverage in the years ahead,
//! and this year's spending against the plan.

use crate::{Result, Vault, check_month, month_end};
use aureum_core::Cents;
use rusqlite::params;
use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FlowItem {
    pub name: String,
    pub amount: Cents,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct MoneyFlow {
    pub month: String,
    /// Recurring income by payer, largest first; invested income is left out.
    pub sources: Vec<FlowItem>,
    pub income: Cents,
    /// Net of refunds, so it can be less than its categories add up to.
    pub everyday: Cents,
    pub big_ticket: Cents,
    /// Everyday spending by top-level category, largest first.
    pub everyday_categories: Vec<FlowItem>,
    pub big_ticket_categories: Vec<FlowItem>,
    /// Income less spending: positive is left over, negative came from savings.
    pub left_over: Cents,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CoverageYear {
    pub year: i32,
    /// Social Security, pensions and deferred compensation from the plan.
    pub income: Cents,
    /// The last 12 months' everyday spending, raised by the plan's inflation.
    pub everyday: Cents,
    pub coverage_percent: Option<f64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SpendingMonth {
    pub month: String,
    /// Spending so far this year, everyday and big-ticket.
    pub actual: Cents,
    /// The plan's spending for the months so far.
    pub plan: Cents,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Outlook {
    pub plan_name: String,
    pub coverage: Vec<CoverageYear>,
    pub spending: Vec<SpendingMonth>,
    /// The plan's spending for the whole year.
    pub plan_year: Cents,
    /// Spending so far less the plan so far: positive is over plan.
    pub variance: Cents,
    pub notes: Vec<String>,
}

/// Groups `(name, cents)` rows, keeping the largest `keep` and folding
/// the rest into "Other".
fn top(mut rows: Vec<(String, i64)>, keep: usize) -> Vec<FlowItem> {
    rows.retain(|r| r.1 > 0);
    rows.sort_by_key(|r| std::cmp::Reverse(r.1));
    let rest: i64 = rows.iter().skip(keep).map(|r| r.1).sum();
    let mut out: Vec<FlowItem> = rows
        .into_iter()
        .take(keep)
        .map(|(name, c)| FlowItem {
            name,
            amount: Cents(c),
        })
        .collect();
    if rest > 0 {
        out.push(FlowItem {
            name: "Other".into(),
            amount: Cents(rest),
        });
    }
    out
}

impl Vault {
    /// Where `month`'s recurring income came from and where spending went.
    pub fn money_flow(&self, month: &str) -> Result<MoneyFlow> {
        check_month(month)?;
        let (from, to) = (format!("{month}-01"), month_end(month));
        let sources: Vec<(String, i64)> = self
            .conn
            .prepare(&format!(
                "SELECT COALESCE(t.merchant, t.description, 'Virtual income'), sum(l.amount_cents)
                 FROM (SELECT transaction_id, account_id, date, category_id, amount_cents FROM bank_ledger
                       UNION ALL
                       SELECT transaction_id, NULL, date, category_id, amount_cents FROM virtual_ledger) l
                 JOIN categories c ON c.id = l.category_id AND c.kind = 'income'
                 LEFT JOIN categories p ON p.id = c.parent_id
                 LEFT JOIN accounts ra ON ra.id = l.account_id
                 LEFT JOIN transactions t ON t.id = l.transaction_id
                 WHERE l.date BETWEEN ?1 AND ?2
                   AND NOT {} AND {}
                 GROUP BY 1",
                crate::decum::portfolio_return_sql(),
                crate::decum::recurring_row_sql()
            ))?
            .query_map(params![from, to], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let spending: Vec<(String, bool, i64)> = self
            .conn
            .prepare(
                "SELECT COALESCE(p.name, c.name),
                        COALESCE(t.big_ticket, CASE COALESCE(c.tier, p.tier) WHEN 'big_ticket' THEN 1 ELSE 0 END),
                        -sum(l.amount_cents)
                 FROM (SELECT transaction_id, date, category_id, amount_cents FROM bank_ledger
                       UNION ALL
                       SELECT transaction_id, date, category_id, amount_cents FROM virtual_ledger) l
                 JOIN categories c ON c.id = l.category_id AND c.kind = 'expense'
                 LEFT JOIN categories p ON p.id = c.parent_id
                 LEFT JOIN transactions t ON t.id = l.transaction_id
                 WHERE l.date BETWEEN ?1 AND ?2
                 GROUP BY 1, 2",
            )?
            .query_map(params![from, to], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let tier = |big: bool| -> Vec<(String, i64)> {
            spending
                .iter()
                .filter(|s| s.1 == big)
                .map(|s| (s.0.clone(), s.2))
                .collect()
        };
        // Totals are signed, so a refund in one category lowers spending;
        // the lists hold only the positive groups the picture can draw.
        let signed = |rows: &[(String, i64)]| rows.iter().map(|r| r.1).sum::<i64>();
        let (income, everyday, big) = (signed(&sources), signed(&tier(false)), signed(&tier(true)));
        let sources = top(sources, 6);
        let everyday_categories = top(tier(false), 8);
        let big_ticket_categories = top(tier(true), 4);
        Ok(MoneyFlow {
            month: month.to_owned(),
            income: Cents(income),
            everyday: Cents(everyday),
            big_ticket: Cents(big),
            left_over: Cents(income - everyday - big),
            sources,
            everyday_categories,
            big_ticket_categories,
        })
    }

    /// Coverage in the years ahead through `last_year`, and this year's
    /// spending month by month against the newest plan.
    pub fn outlook(&self, today: &str, last_year: i32) -> Result<Outlook> {
        crate::check_date(today)?;
        let this_month = &today[..7];
        let year: i32 = today[..4].parse().unwrap_or(2026);
        let (plan, mut notes) = self.plan_for_tax_year()?;
        let inflation = plan.assumptions.inflation_percent / 100.0;
        let report = self.tier_report(
            &crate::next_month(&format!("{}-{}", year - 1, &this_month[5..])),
            this_month,
        )?;
        let everyday_now = report.total.everyday.0;

        let mut coverage = Vec::new();
        match self.retirement_projection(&plan) {
            Ok(p) => {
                for row in p.years.iter().filter(|r| r.year <= last_year) {
                    let grown = (everyday_now as f64 * (1.0 + inflation).powi(row.year - year))
                        .round() as i64;
                    let income = row.social_security.0 + row.other_income.0;
                    coverage.push(CoverageYear {
                        year: row.year,
                        income: Cents(income),
                        everyday: Cents(grown),
                        coverage_percent: (grown > 0)
                            .then(|| (income as f64 / grown as f64 * 1000.0).round() / 10.0),
                    });
                }
            }
            Err(e) => notes.push(format!("The retirement plan can't be projected: {e}")),
        }

        // This year's plan spending in this year's dollars.
        let monthly_plan = (plan.monthly_spending.0 as f64
            * (1.0 + inflation).powi(year - plan.dollars_year))
        .round() as i64;
        let ytd = self.tier_report(&format!("{year}-01"), this_month)?;
        let mut actual = 0;
        let spending: Vec<SpendingMonth> = ytd
            .months
            .iter()
            .enumerate()
            .map(|(i, m)| {
                actual += m.everyday.0 + m.big_ticket.0;
                SpendingMonth {
                    month: m.month.clone(),
                    actual: Cents(actual),
                    plan: Cents(monthly_plan * (i as i64 + 1)),
                }
            })
            .collect();
        let variance = spending
            .last()
            .map_or(0, |m: &SpendingMonth| m.actual.0 - m.plan.0);
        Ok(Outlook {
            variance: Cents(variance),
            plan_name: plan.name,
            coverage,
            spending,
            plan_year: Cents(monthly_plan * 12),
            notes,
        })
    }
}
