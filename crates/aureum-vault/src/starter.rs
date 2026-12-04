//! Reviewable local setup from posted transaction history.

use crate::{
    Error, IncomeStream, PlanTemplate, RecurringBill, Result, Vault,
    import::day_number,
    income_streams::{match_streams, payer_matches, payment_due, usual_day, write_stream},
    invalid, merchant_key, month_end, next_month, previous_month,
    retirement::title_case,
};
use aureum_core::{
    Cents,
    retirement::{self, IncomeKind, Stream},
};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashSet},
};

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct StarterPreview {
    pub as_of: String,
    pub budget_month: String,
    pub bills: Vec<RecurringBill>,
    pub income: Vec<StarterIncome>,
    pub budgets: Vec<StarterBudget>,
    pub retirement_plan: Option<PlanTemplate>,
    pub retirement_note: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StarterIncomeKind {
    Paycheck,
    SocialSecurity,
    Pension,
    Dividend,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct StarterIncome {
    pub transaction_id: i64,
    pub kind: StarterIncomeKind,
    pub amount: Cents,
    pub stream: IncomeStream,
    pub investment: bool,
    #[serde(skip)]
    saved: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct StarterBudget {
    pub category_id: i64,
    pub category: String,
    pub amount: Cents,
}

/// Omitted item lists select every suggestion in that enabled section.
/// A supplied list limits Apply to the items reviewed in Preview.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct StarterSelection {
    pub apply_bills: bool,
    pub apply_income: bool,
    pub apply_budgets: bool,
    pub apply_retirement_plan: bool,
    pub bill_keys: Option<Vec<String>>,
    pub income_transaction_ids: Option<Vec<i64>>,
    pub budget_category_ids: Option<Vec<i64>>,
}

#[derive(Debug, Default, Serialize, PartialEq, Eq)]
pub struct StarterApplied {
    pub bills: usize,
    pub income: usize,
    pub budgets: usize,
    pub retirement_plan_id: Option<i64>,
}

fn selected<T: PartialEq>(only: &Option<Vec<T>>, id: &T) -> bool {
    only.as_ref().is_none_or(|ids| ids.contains(id))
}

fn validate_ids(ids: &Option<Vec<i64>>) -> Result<()> {
    if ids.iter().flatten().any(|id| *id <= 0) {
        return invalid(
            "The setup selection has an invalid item. Refresh the preview and try again.",
        );
    }
    Ok(())
}

impl Vault {
    pub fn preview_post_import_starter(&self) -> Result<StarterPreview> {
        let today = crate::today();
        let as_of: Option<String> = self.conn.query_row(
            "SELECT max(t.date) FROM transactions t JOIN accounts a ON a.id = t.account_id
             WHERE t.date <= ?1 AND t.pending = 0 AND a.archived = 0",
            [&today],
            |r| r.get(0),
        )?;
        let as_of = as_of.unwrap_or_else(|| today.clone());
        let bill_watch = self.recurring_bills(&as_of)?;
        let income = self.starter_income(&as_of)?;
        let (budgets, observed) = self.starter_budgets(&as_of)?;
        let (retirement_plan, retirement_note) =
            self.starter_retirement(&income, observed, bill_watch.monthly_total)?;
        Ok(StarterPreview {
            as_of,
            budget_month: today[..7].into(),
            bills: bill_watch
                .bills
                .into_iter()
                .filter(|b| !b.tracked)
                .collect(),
            income: income.into_iter().filter(|i| !i.saved).collect(),
            budgets,
            retirement_plan,
            retirement_note,
        })
    }

    pub fn apply_post_import_starter(
        &mut self,
        selection: &StarterSelection,
    ) -> Result<StarterApplied> {
        if self
            .conn
            .pragma_query_value(None, "query_only", |r| r.get::<_, bool>(0))?
        {
            return invalid(
                "This is a read-only copy. Unlock the writable vault to save Quick-Start setup.",
            );
        }
        self.conn.execute_batch("SAVEPOINT post_import_starter")?;
        let result = self.apply_starter_selection(selection).and_then(|applied| {
            self.conn.execute_batch("RELEASE post_import_starter")?;
            Ok(applied)
        });
        if result.is_err() {
            self.conn
                .execute_batch("ROLLBACK TO post_import_starter; RELEASE post_import_starter")?;
        }
        result
    }

    fn apply_starter_selection(&mut self, selection: &StarterSelection) -> Result<StarterApplied> {
        let preview = self.preview_post_import_starter()?;
        let mut applied = StarterApplied::default();
        if selection.apply_bills {
            for bill in preview
                .bills
                .iter()
                .filter(|b| selected(&selection.bill_keys, &b.key))
            {
                applied.bills += self.conn.execute(
                    "INSERT OR IGNORE INTO tracked_recurring_bills (key, category_id) VALUES (?1, ?2)",
                    params![bill.key, bill.category_id],
                )?;
            }
        }
        if selection.apply_income {
            validate_ids(&selection.income_transaction_ids)?;
            for income in preview
                .income
                .iter()
                .filter(|i| selected(&selection.income_transaction_ids, &i.transaction_id))
            {
                write_stream(&self.conn, &income.stream)?;
                applied.income += 1;
            }
            if applied.income > 0 {
                match_streams(&self.conn)?;
                crate::categories::set_budget_dates(&self.conn)?;
            }
        }
        if selection.apply_budgets {
            validate_ids(&selection.budget_category_ids)?;
            for budget in preview
                .budgets
                .iter()
                .filter(|b| selected(&selection.budget_category_ids, &b.category_id))
            {
                self.set_budget(
                    budget.category_id,
                    &preview.budget_month,
                    budget.amount,
                    false,
                )?;
                applied.budgets += 1;
            }
        }
        if selection.apply_retirement_plan
            && let Some(draft) = preview.retirement_plan
        {
            applied.retirement_plan_id = Some(self.save_retirement_plan(0, &draft.plan)?);
        }
        Ok(applied)
    }

    fn starter_budgets(&self, as_of: &str) -> Result<(Vec<StarterBudget>, Cents)> {
        let (first, last): (Option<String>, Option<String>) = self.conn.query_row(
            "SELECT min(t.date), max(t.date) FROM transactions t JOIN accounts a ON a.id = t.account_id
             WHERE t.date <= ?1 AND t.pending = 0 AND a.archived = 0
               AND a.kind IN ('checking', 'savings', 'cash', 'credit_card')",
            [as_of],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let (Some(first), Some(last)) = (first, last) else {
            return Ok((vec![], Cents::ZERO));
        };
        let after = if first.ends_with("-01") {
            first[..7].into()
        } else {
            next_month(&first[..7])
        };
        let mut month = if last == month_end(&last[..7]) {
            last[..7].into()
        } else {
            previous_month(&last[..7])
        };
        let mut months = Vec::new();
        while month >= after && months.len() < 6 {
            months.push(month.clone());
            month = previous_month(&month);
        }
        if months.len() < 2 {
            return Ok((vec![], Cents::ZERO));
        }
        let from = format!("{}-01", months.last().expect("at least two full months"));
        let through = month_end(&months[0]);
        let active: HashSet<String> = self.conn.prepare(
            "SELECT DISTINCT substr(t.date, 1, 7) FROM transactions t JOIN accounts a ON a.id = t.account_id
             WHERE t.date BETWEEN ?1 AND ?2 AND t.pending = 0 AND a.archived = 0
               AND a.kind IN ('checking', 'savings', 'cash', 'credit_card')",
        )?.query_map(params![from, through], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        months.retain(|m| active.contains(m));
        if months.len() < 2 {
            return Ok((vec![], Cents::ZERO));
        }
        let mut stmt = self.conn.prepare(
            "WITH budgeted AS (
                 SELECT DISTINCT COALESCE(c.parent_id, c.id) AS id
                 FROM budgets b JOIN categories c ON c.id = b.category_id
             )
             SELECT substr(t.date, 1, 7), COALESCE(p.id, c.id), COALESCE(p.name, c.name),
                    budgeted.id IS NOT NULL, -sum(b.amount_cents)
             FROM transactions t JOIN bank_ledger b ON b.transaction_id = t.id
             JOIN accounts a ON a.id = t.account_id
             LEFT JOIN categories c ON c.id = b.category_id
             LEFT JOIN categories p ON p.id = c.parent_id
             LEFT JOIN budgeted ON budgeted.id = COALESCE(p.id, c.id)
             WHERE t.date BETWEEN ?1 AND ?2 AND t.pending = 0 AND a.archived = 0
               AND a.kind IN ('checking', 'savings', 'cash', 'credit_card')
               AND (c.kind = 'expense' OR (c.id IS NULL AND b.amount_cents < 0))
               AND COALESCE(t.big_ticket, COALESCE(c.tier, p.tier) = 'big_ticket', 0) = 0
             GROUP BY 1, 2, 3, 4",
        )?;
        let rows = stmt.query_map(params![from, through], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, bool>(3)?,
                r.get::<_, i64>(4)?,
            ))
        })?;
        let mut totals = vec![0_i64; months.len()];
        let mut by_category = BTreeMap::new();
        for row in rows {
            let (month, category_id, category, budgeted, amount) = row?;
            let index = months
                .iter()
                .position(|m| *m == month)
                .expect("query is bounded by full months");
            totals[index] = totals[index]
                .checked_add(amount)
                .ok_or_else(|| Error::Invalid("Monthly spending is too large.".into()))?;
            if !budgeted && let (Some(id), Some(name)) = (category_id, category) {
                by_category
                    .entry((id, name))
                    .or_insert_with(|| vec![0_i64; months.len()])[index] = amount;
            }
        }
        let mut budgets = Vec::new();
        for ((category_id, category), mut amounts) in by_category {
            amounts.sort_unstable();
            // Use the lower median so one large month cannot set a target in a short import.
            let amount = amounts[(amounts.len() - 1) / 2];
            if amount > 0 && amounts.iter().filter(|a| **a > 0).count() >= 2 {
                budgets.push(StarterBudget {
                    category_id,
                    category,
                    amount: Cents(amount),
                });
            }
        }
        budgets.sort_by_key(|b| (Reverse(b.amount), b.category_id));
        totals.sort_unstable();
        Ok((budgets, Cents(totals[(totals.len() - 1) / 2].max(0))))
    }

    fn starter_retirement(
        &self,
        income: &[StarterIncome],
        observed: Cents,
        bills: Cents,
    ) -> Result<(Option<PlanTemplate>, Option<String>)> {
        let has_plan: bool =
            self.conn
                .query_row("SELECT EXISTS (SELECT 1 FROM scenarios)", [], |r| r.get(0))?;
        if has_plan {
            return Ok((None, Some("A retirement plan is already saved.".into())));
        }
        let spending = if observed > Cents::ZERO {
            observed
        } else {
            bills
        };
        let mut draft = match self.retirement_draft_with_spending(Some(spending)) {
            Ok(draft) => draft,
            Err(Error::Invalid(_)) => {
                return Ok((
                    None,
                    Some("Add a cash or taxable account to start a retirement plan.".into()),
                ));
            }
            Err(error) => return Err(error),
        };
        let plan = &mut draft.plan;
        plan.name = "Quick-Start retirement plan".into();
        plan.state_tax_override_bps = self.household()?.state_tax_override_bps;
        if plan.monthly_spending.0.checked_mul(12).is_none() {
            return Ok((
                None,
                Some("Monthly spending is too large to start a retirement plan.".into()),
            ));
        }
        draft.notes.push(if plan.monthly_spending > spending {
            "Spending starts at the floor saved under Household.".into()
        } else if observed > Cents::ZERO {
            "Spending uses the lower median of recent full months, including uncategorized outflows.".into()
        } else if bills > Cents::ZERO {
            "Spending starts with detected monthly bills. Add other living costs in the plan.".into()
        } else {
            "Enter a spending target as you add history or household expenses.".into()
        });
        let balances = self.latest_balances()?;
        if plan
            .accounts
            .iter()
            .any(|a| !balances.contains_key(&a.account_id))
        {
            draft.notes.push("Accounts with no recorded balance start at $0. Add balances to include those funds.".into());
        }
        let mut benefit_owner = 0;
        for candidate in income.iter().filter(|i| !i.investment) {
            let start = candidate
                .stream
                .start_month
                .as_deref()
                .expect("starter streams have an observed start month");
            if candidate
                .stream
                .end_month
                .as_deref()
                .is_some_and(|end| end < start)
            {
                continue;
            }
            let kind = match candidate.kind {
                StarterIncomeKind::SocialSecurity => IncomeKind::SocialSecurity,
                StarterIncomeKind::Pension => IncomeKind::Pension,
                _ => IncomeKind::Other,
            };
            let monthly = if candidate.stream.biweekly_anchor.is_some() {
                i64::try_from((i128::from(candidate.amount.0) * 26 + 6) / 12).ok()
            } else {
                Some(candidate.amount.0)
            };
            let Some(monthly) = monthly.filter(|a| a.checked_mul(12).is_some()) else {
                return Ok((
                    None,
                    Some("An income payment is too large to start a retirement plan.".into()),
                ));
            };
            let owner = if kind == IncomeKind::SocialSecurity {
                let owner = &plan.people[benefit_owner.min(plan.people.len() - 1)];
                benefit_owner += 1;
                owner
            } else {
                &plan.people[0]
            };
            plan.income.push(Stream {
                id: format!("starter-{}", candidate.transaction_id),
                name: candidate.stream.name.clone(),
                kind,
                owner: owner.id.clone(),
                monthly: Cents(monthly),
                start: start.into(),
                end: candidate.stream.end_month.clone().or_else(|| {
                    (candidate.kind == StarterIncomeKind::Paycheck)
                        .then(|| format!("{}-12", plan.first_year))
                }),
                cola: kind == IncomeKind::SocialSecurity,
                earns_percent: None,
                already_paying: None,
            });
        }
        if income.iter().any(|i| !i.investment) {
            draft.notes.push("Income amounts come from deposits. Check gross amounts, ownership, and when each payment stops.".into());
        }
        if income.iter().any(|i| i.kind == StarterIncomeKind::Paycheck) {
            draft.notes.push(format!(
                "Paychecks with no saved end date run through December {} in this plan.",
                plan.first_year
            ));
        }
        if income.iter().any(|i| i.investment) {
            draft
                .notes
                .push("Brokerage dividends are treated as part of portfolio returns.".into());
        }
        if retirement::validate(plan).is_err() {
            return Ok((None, Some("Review household details and include a cash or taxable account to start a retirement plan.".into())));
        }
        Ok((Some(draft), None))
    }
}

struct Deposit {
    id: i64,
    date: String,
    amount: i64,
    description: String,
    category_id: Option<i64>,
    category: Option<String>,
    stream_id: Option<i64>,
}

fn income_kind(description: &str, category: &str) -> Option<StarterIncomeKind> {
    use StarterIncomeKind::*;
    let description = description
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let text = format!("{description} {}", category.to_lowercase());
    if ["ssa treas", "soc sec", "social security"]
        .iter()
        .any(|p| text.contains(p))
    {
        Some(SocialSecurity)
    } else if ["pension", "annuity"].iter().any(|p| text.contains(p)) {
        Some(Pension)
    } else if description.contains("dividend")
        || description
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| w == "div")
    {
        Some(Dividend)
    } else if ["paycheck", "payroll", "salary", "direct deposit", "dir dep"]
        .iter()
        .any(|p| text.contains(p))
    {
        Some(Paycheck)
    } else {
        None
    }
}

fn biweekly(run: &[Deposit]) -> bool {
    run.get(1)
        .is_some_and(|next| day_number(&next.date) - day_number(&run[0].date) < 20)
}

fn schedule_distance(date: &str, day: i64, anchor: Option<&str>) -> i64 {
    (day_number(date) - day_number(&payment_due(date, day, anchor))).abs()
}

// shortcut: look for consecutive monthly or 14-day runs with similar amounts, expand when another cadence is needed.
fn income_runs(deposits: Vec<Deposit>) -> Vec<Vec<Deposit>> {
    let mut runs: Vec<Vec<Deposit>> = Vec::new();
    for deposit in deposits {
        let best = runs
            .iter_mut()
            .filter_map(|run| {
                let last = run.last().expect("a run has a first deposit");
                let gap = day_number(&deposit.date) - day_number(&last.date);
                let fits_biweekly = (11..=17).contains(&gap)
                    && (run.len() == 1 || biweekly(run))
                    && schedule_distance(&deposit.date, 1, Some(&run[0].date)) <= 3;
                let fits_monthly = (23..=38).contains(&gap) && !biweekly(run);
                let difference = deposit.amount.abs_diff(last.amount);
                ((fits_monthly || fits_biweekly)
                    && i128::from(difference) * 4 <= i128::from(last.amount))
                .then_some((difference, run))
            })
            .min_by_key(|(difference, _)| *difference);
        if let Some((_, run)) = best {
            run.push(deposit);
        } else {
            runs.push(vec![deposit]);
        }
    }
    runs
}

impl Vault {
    fn starter_income(&self, as_of: &str) -> Result<Vec<StarterIncome>> {
        let existing = self.income_streams()?;
        let categories = self.categories()?;
        let mut stmt = self.conn.prepare(
            "SELECT t.id, t.account_id, a.name, a.kind IN ('brokerage','retirement'),
                    t.date, t.amount_cents, t.description, t.merchant, c.id,
                    CASE WHEN p.name IS NULL THEN c.name ELSE p.name || ' / ' || c.name END,
                    t.income_stream_id
             FROM transactions t JOIN accounts a ON a.id = t.account_id
             LEFT JOIN categories c ON c.id = t.category_id
             LEFT JOIN categories p ON p.id = c.parent_id
             WHERE t.date > date(?1, '-200 days') AND t.date <= ?1 AND t.amount_cents > 0
               AND t.pending = 0 AND a.archived = 0
               AND a.kind IN ('checking', 'savings', 'cash', 'brokerage', 'retirement')
               AND COALESCE(c.kind, 'income') = 'income'
               AND NOT EXISTS (SELECT 1 FROM splits WHERE transaction_id = t.id)
             ORDER BY t.date, t.id",
        )?;
        type IncomeGroup = (String, bool, StarterIncomeKind, Vec<Deposit>);
        let mut groups = BTreeMap::<(i64, String), IncomeGroup>::new();
        let rows = stmt.query_map([as_of], |r| {
            Ok((
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, bool>(3)?,
                r.get::<_, Option<String>>(7)?,
                Deposit {
                    id: r.get(0)?,
                    date: r.get(4)?,
                    amount: r.get(5)?,
                    description: r.get(6)?,
                    category_id: r.get(8)?,
                    category: r.get(9)?,
                    stream_id: r.get(10)?,
                },
            ))
        })?;
        for row in rows {
            let (account_id, account, investment, merchant, deposit) = row?;
            let text = format!(
                "{} {}",
                deposit.description,
                merchant.as_deref().unwrap_or("")
            );
            let Some(kind) = income_kind(&text, deposit.category.as_deref().unwrap_or(""))
                .filter(|kind| !investment || *kind == StarterIncomeKind::Dividend)
            else {
                continue;
            };
            let payer = merchant_key(
                merchant
                    .as_deref()
                    .filter(|m| !m.trim().is_empty())
                    .unwrap_or(&deposit.description),
            )
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
            if !payer.is_empty() {
                groups
                    .entry((account_id, payer))
                    .or_insert_with(|| (account, investment, kind, vec![]))
                    .3
                    .push(deposit);
            }
        }
        let mut candidates = Vec::new();
        for ((account_id, payer), (account, investment, kind, deposits)) in groups {
            for run in income_runs(deposits) {
                let fortnightly = biweekly(&run);
                let last = run.last().expect("a run has a first deposit");
                let age = day_number(as_of) - day_number(&last.date);
                if (fortnightly && (run.len() < 4 || age > 24))
                    || (!fortnightly && (run.len() < 3 || age > 45))
                {
                    continue;
                }
                let dates: Vec<&str> = run.iter().map(|d| d.date.as_str()).collect();
                let day = usual_day(&dates);
                let anchor = if fortnightly {
                    dates.iter().copied().min_by_key(|anchor| {
                        dates
                            .iter()
                            .map(|date| schedule_distance(date, day, Some(anchor)))
                            .sum::<i64>()
                    })
                } else {
                    None
                };
                let start = payment_due(dates[0], day, anchor);
                let window = dates
                    .iter()
                    .map(|d| schedule_distance(d, day, anchor))
                    .max()
                    .unwrap_or(0)
                    .max(3);
                if window > 7 {
                    continue;
                }
                let mut amounts: Vec<i64> = run.iter().map(|d| d.amount).collect();
                amounts.sort_unstable();
                let amount = amounts[amounts.len() / 2];
                let (min, max) = (amounts[0], amounts[amounts.len() - 1]);
                let found = existing.iter().find(|s| {
                    run.iter().any(|d| d.stream_id == Some(s.id))
                        || (s.account_id.is_none_or(|a| a == account_id)
                            && s.min.0 <= max
                            && s.max.0 >= min
                            && (payer_matches(&s.payer, &payer)
                                || payer_matches(&payer, &s.name)
                                || (s.payer.is_empty()
                                    && schedule_distance(
                                        &last.date,
                                        s.day,
                                        s.biweekly_anchor.as_deref(),
                                    ) <= s.window_days)))
                });
                let fallback = match kind {
                    StarterIncomeKind::Paycheck => "Income / Paycheck",
                    StarterIncomeKind::Dividend => "Income / Interest and dividends",
                    _ => "Income / Other income",
                };
                let category = categories
                    .iter()
                    .find(|c| c.kind == "income" && c.path == fallback);
                candidates.push(StarterIncome {
                    transaction_id: last.id,
                    kind,
                    amount: Cents(amount),
                    investment,
                    saved: found.is_some(),
                    stream: IncomeStream {
                        id: 0,
                        name: found.map_or_else(|| title_case(&payer), |s| s.name.clone()),
                        account_id: Some(account_id),
                        account: Some(account.clone()),
                        payer: payer.clone(),
                        min: Cents(min),
                        max: Cents(max),
                        day,
                        biweekly_anchor: anchor.map(str::to_owned),
                        window_days: window,
                        category_id: last.category_id.or_else(|| category.map(|c| c.id)),
                        category: last
                            .category
                            .clone()
                            .or_else(|| category.map(|c| c.path.clone())),
                        start_month: Some(start[..7].into()),
                        end_month: found.and_then(|s| s.end_month.clone()),
                    },
                });
            }
        }
        candidates.sort_by_key(|i| (Reverse(i.amount), i.transaction_id));
        Ok(candidates)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Household, HouseholdPerson};
    use aureum_core::{
        cockpit,
        ingest::{AccountKind, Balance, Batch, SourceAccount, Transaction},
    };

    fn imported_vault() -> (tempfile::TempDir, Vault) {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::create(dir.path(), "synthetic starter test").unwrap();
        let mut batch = Batch {
            source: "ofx".into(),
            accounts: [
                ("checking", "Fictional Checking", AccountKind::Checking),
                ("brokerage", "Fictional Brokerage", AccountKind::Brokerage),
            ]
            .map(|(id, name, kind)| SourceAccount {
                source_account_id: id.into(),
                name: name.into(),
                kind,
                institution: None,
                mask: None,
            })
            .into(),
            balances: [("checking", 2_000_000), ("brokerage", 12_000_000)]
                .map(|(id, amount)| Balance {
                    source_account_id: id.into(),
                    as_of: "2026-10-31".into(),
                    balance: Cents(amount),
                })
                .into(),
            ..Default::default()
        };
        let mut post = |account: &str, date: &str, description: &str, amount, pending| {
            batch.transactions.push(Transaction {
                source_account_id: account.into(),
                source_txn_id: batch.transactions.len().to_string(),
                date: date.into(),
                amount: Cents(amount),
                description: description.into(),
                merchant: None,
                pending,
                category_hint: None,
                raw: serde_json::Value::Null,
            });
        };
        post("checking", "2026-06-30", "OPENING DEPOSIT", 25_000, false);
        for (month, groceries) in [(7, 5_000), (8, 6_000), (9, 5_900), (10, 6_000)] {
            let mut in_month = |day, description, amount| {
                post(
                    "checking",
                    &format!("2026-{month:02}-{day:02}"),
                    description,
                    amount,
                    false,
                );
            };
            in_month(3, "SSA TREAS 310", 150_000);
            in_month(5, "SAFEWAY 0213", -groceries);
            in_month(10, "NETFLIX", -1_600);
            in_month(15, "COUNTY PENSION 347", 90_000);
            in_month(16, "SAFEWAY 0213", -7_000);
            in_month(20, "VERIZON WIRELESS", -6_000);
            in_month(25, "TRANSFER FROM SAVINGS", 50_000);
            in_month(26, "TRANSFER TO SAVINGS", -75_000);
            post(
                "brokerage",
                &format!("2026-{month:02}-15"),
                "BALANCED FUND DIVIDEND",
                2_000,
                false,
            );
        }
        for date in [
            "2026-09-04",
            "2026-09-18",
            "2026-10-02",
            "2026-10-16",
            "2026-10-30",
        ] {
            post("checking", date, "ACME PAYROLL 44", 100_000, false);
        }
        post("checking", "2026-10-27", "SAFEWAY 0213", -200_000, false);
        post("checking", "2026-10-28", "EXPEDIA", -300_000, false);
        post("checking", "2026-10-29", "VERIZON WIRELESS", -9_900, true);
        post(
            "checking",
            "2026-10-31",
            "TRANSFER FROM SAVINGS",
            50_000,
            false,
        );
        post("checking", "2026-11-03", "SAFEWAY 0213", -300_000, false);
        let transfer = vault
            .categories()
            .unwrap()
            .into_iter()
            .find(|c| c.path == "Transfers / Between accounts")
            .unwrap();
        vault
            .save_rule(crate::Rule {
                id: 0,
                priority: 0,
                field: "description".into(),
                pattern: "transfer".into(),
                account_id: None,
                category_id: Some(transfer.id),
                merchant: None,
                month_day: None,
            })
            .unwrap();
        vault.import(&batch).unwrap();
        vault
            .save_household(&Household {
                people: vec![HouseholdPerson {
                    id: "p1".into(),
                    name: "Pat".into(),
                    birth_date: Some("1960-07-01".into()),
                }],
                filing_status: "single".into(),
                state: Some("VA".into()),
                ..Household::default()
            })
            .unwrap();
        (dir, vault)
    }

    #[test]
    fn preview_reads_imported_patterns_and_prepares_a_working_cockpit() {
        let (_dir, vault) = imported_vault();
        let preview = vault.preview_post_import_starter().unwrap();
        assert_eq!(vault.preview_post_import_starter().unwrap(), preview);
        assert_eq!(preview.bills.len(), 2);
        assert!(
            preview
                .bills
                .iter()
                .any(|b| b.expected_amount == Cents(6_000))
        );
        assert_eq!(preview.income.len(), 4);
        assert!(
            preview.income.iter().any(
                |i| i.kind == StarterIncomeKind::Paycheck && i.stream.biweekly_anchor.is_some()
            )
        );
        assert!(
            preview
                .income
                .iter()
                .any(|i| i.kind == StarterIncomeKind::Dividend)
        );
        assert_eq!(
            preview
                .budgets
                .iter()
                .find(|b| b.category == "Food")
                .unwrap()
                .amount,
            Cents(12_900)
        );
        assert!(!preview.budgets.iter().any(|b| b.category == "Travel"));
        assert!(vault.income_streams().unwrap().is_empty());
        assert!(vault.retirement_plans().unwrap().is_empty());
        assert!(
            vault
                .budget_report(&preview.budget_month)
                .unwrap()
                .lines
                .is_empty()
        );
        let plan = preview.retirement_plan.unwrap().plan;
        assert_eq!(plan.people[0].birth_year, 1960);
        assert_eq!(plan.state.as_deref(), Some("VA"));
        assert_eq!(plan.monthly_spending, Cents(20_500));
        assert_eq!(plan.accounts.len(), 2);
        assert!(
            plan.income
                .iter()
                .any(|s| s.kind == IncomeKind::SocialSecurity)
        );
        assert!(plan.income.iter().any(|s| s.kind == IncomeKind::Pension));
        assert!(
            plan.income
                .iter()
                .any(|s| s.kind == IncomeKind::Other && s.monthly == Cents(216_667))
        );
        let report = cockpit::project(
            &plan,
            &vault.latest_balances().unwrap(),
            plan.first_year,
            None,
        )
        .unwrap();
        assert_eq!(report.paycheck.year, plan.first_year);
        assert!(!report.guardrails.is_empty());
    }

    #[test]
    fn applying_a_subset_and_replaying_it_only_saves_the_checked_items() {
        let (_dir, mut vault) = imported_vault();
        let before = vault.preview_post_import_starter().unwrap();
        let bill = &before.bills[0];
        let selection = StarterSelection {
            apply_bills: true,
            apply_budgets: true,
            bill_keys: Some(vec![bill.key.clone()]),
            budget_category_ids: Some(vec![before.budgets[0].category_id]),
            ..Default::default()
        };
        let applied = vault.apply_post_import_starter(&selection).unwrap();
        assert_eq!(
            (
                applied.bills,
                applied.income,
                applied.budgets,
                applied.retirement_plan_id
            ),
            (1, 0, 1, None)
        );
        assert_eq!(
            vault.apply_post_import_starter(&selection).unwrap(),
            StarterApplied::default()
        );
        let after = vault.preview_post_import_starter().unwrap();
        assert_eq!(after.bills.len(), before.bills.len() - 1);
        assert_eq!(after.budgets.len(), before.budgets.len() - 1);
        assert_eq!(after.income, before.income);
        let watch = vault.recurring_bills(&before.as_of).unwrap();
        assert_eq!(watch.bills.len(), before.bills.len());
        assert!(watch.bills.iter().any(|b| b.key == bill.key && b.tracked));
        assert_eq!(
            vault
                .budget_report(&before.budget_month)
                .unwrap()
                .lines
                .len(),
            1
        );
    }

    #[test]
    fn applied_biweekly_income_reaches_forecast_and_a_saved_plan_stays_active() {
        let (_dir, mut vault) = imported_vault();
        let preview = vault.preview_post_import_starter().unwrap();
        let paycheck = preview
            .income
            .iter()
            .find(|i| i.kind == StarterIncomeKind::Paycheck)
            .unwrap();
        let dividend = preview.income.iter().find(|i| i.investment).unwrap();
        let selection = StarterSelection {
            apply_income: true,
            apply_retirement_plan: true,
            income_transaction_ids: Some(vec![paycheck.transaction_id, dividend.transaction_id]),
            ..Default::default()
        };
        let applied = vault.apply_post_import_starter(&selection).unwrap();
        assert_eq!(applied.income, 2);
        assert_eq!(
            vault.active_retirement_plan().unwrap().unwrap().id,
            applied.retirement_plan_id.unwrap()
        );
        assert_eq!(
            vault.apply_post_import_starter(&selection).unwrap(),
            StarterApplied::default()
        );
        let forecast = vault.cash_forecast("2026-10-31", 60, 0).unwrap();
        let dates: Vec<_> = forecast
            .events
            .iter()
            .filter(|e| e.name == paycheck.stream.name)
            .map(|e| e.date.as_str())
            .collect();
        assert_eq!(
            dates,
            ["2026-11-13", "2026-11-27", "2026-12-11", "2026-12-25"]
        );
        assert!(
            !forecast
                .events
                .iter()
                .any(|e| e.name == dividend.stream.name)
        );
        assert_eq!(
            vault
                .everyday_income("2026-10", "2026-10-31")
                .unwrap()
                .received_total,
            Cents(300_000)
        );
        assert!(
            vault
                .preview_post_import_starter()
                .unwrap()
                .retirement_plan
                .is_none()
        );
        assert_eq!(vault.retirement_plans().unwrap().len(), 1);
    }

    #[test]
    fn an_existing_expected_payment_and_an_earlier_budget_stay_out_of_quick_start() {
        let (_dir, mut vault) = imported_vault();
        let before = vault.preview_post_import_starter().unwrap();
        let pension = before
            .income
            .iter()
            .find(|i| i.kind == StarterIncomeKind::Pension)
            .unwrap();
        let id = vault.save_income_stream(pension.stream.clone()).unwrap();
        let food = before
            .budgets
            .iter()
            .find(|b| b.category == "Food")
            .unwrap();
        vault
            .set_budget(food.category_id, "2026-10", Cents(31_234), true)
            .unwrap();
        let after = vault.preview_post_import_starter().unwrap();
        assert!(
            !after
                .income
                .iter()
                .any(|i| i.kind == StarterIncomeKind::Pension)
        );
        assert!(
            !after
                .budgets
                .iter()
                .any(|b| b.category_id == food.category_id)
        );
        assert_eq!(vault.income_streams().unwrap()[0].id, id);
        let saved = vault.budget_report("2026-10").unwrap();
        assert_eq!(saved.lines[0].budgeted, Cents(31_234));
        assert!(saved.lines[0].rollover);
    }

    #[test]
    fn a_plan_the_owner_already_saved_is_preserved() {
        let (_dir, mut vault) = imported_vault();
        let mut plan = vault
            .preview_post_import_starter()
            .unwrap()
            .retirement_plan
            .unwrap()
            .plan;
        plan.name = "My saved plan".into();
        plan.monthly_spending = Cents(123_400);
        let id = vault.save_retirement_plan(0, &plan).unwrap();
        assert!(
            vault
                .preview_post_import_starter()
                .unwrap()
                .retirement_plan
                .is_none()
        );
        let selected = StarterSelection {
            apply_retirement_plan: true,
            ..Default::default()
        };
        assert_eq!(
            vault
                .apply_post_import_starter(&selected)
                .unwrap()
                .retirement_plan_id,
            None
        );
        let plans = vault.retirement_plans().unwrap();
        assert_eq!(plans.len(), 1);
        assert_eq!((plans[0].id, &plans[0].plan), (id, &plan));
    }

    #[test]
    fn invalid_selection_rolls_back_previous_sections_and_read_only_can_preview() {
        let (_dir, mut vault) = imported_vault();
        let before = vault.preview_post_import_starter().unwrap();
        let invalid = StarterSelection {
            apply_bills: true,
            apply_income: true,
            apply_budgets: true,
            budget_category_ids: Some(vec![-1]),
            ..Default::default()
        };
        assert!(vault.apply_post_import_starter(&invalid).is_err());
        assert!(vault.income_streams().unwrap().is_empty());
        assert_eq!(vault.preview_post_import_starter().unwrap(), before);
        vault.set_read_only().unwrap();
        assert_eq!(vault.preview_post_import_starter().unwrap(), before);
        let error = vault
            .apply_post_import_starter(&StarterSelection {
                apply_bills: true,
                ..Default::default()
            })
            .unwrap_err();
        assert!(error.to_string().contains("read-only"));
    }
}
