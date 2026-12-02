//! What the setup guide may see: one short, read-only summary per step.
//! Long digit runs are masked and account numbers are cut to their last
//! four digits, as in the merchant-list export; the vault file, keys and
//! passphrase never leave. The owner can read each summary before it is sent.
//! Every text field is masked, account names included; the guide names an
//! account by its `account_id`, never by its full name.

use crate::{Result, Vault, invalid, mask_numbers};
use rusqlite::params;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;

/// The guide's steps, in order.
pub const GUIDE_STEPS: [&str; 5] = ["history", "categories", "income", "budgets", "plan"];

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct GuideSummary {
    pub step: String,
    /// Pretty-printed JSON, exactly what is sent.
    pub text: String,
}

fn account_label(name: &str, mask: Option<&str>) -> String {
    let name = mask_numbers(name);
    if let Some(mask) = mask
        && let Some((start, _)) = mask.char_indices().nth_back(3)
    {
        return format!("{name} (…{})", &mask[start..]);
    }
    name
}

impl Vault {
    pub fn guide_summary(&self, step: &str, today: &str) -> Result<GuideSummary> {
        let value = match step {
            "history" => self.guide_history()?,
            "categories" => self.guide_categories()?,
            "income" => self.guide_income(today)?,
            "budgets" => self.guide_budgets(today)?,
            "plan" => self.guide_plan()?,
            _ => return invalid(format!("There is no guide step called {step}.")),
        };
        Ok(GuideSummary {
            step: step.to_owned(),
            text: serde_json::to_string_pretty(&value).unwrap_or_default(),
        })
    }

    fn guide_accounts(&self) -> Result<Vec<Value>> {
        Ok(self
            .accounts()?
            .into_iter()
            .filter(|a| !a.archived)
            .map(|a| {
                json!({
                    "account_id": a.id,
                    "shown_as": account_label(&a.name, a.mask.as_deref()),
                    "kind": a.kind,
                    "tax_treatment": a.tax_treatment,
                    "balance": a.balance,
                })
            })
            .collect())
    }

    fn guide_history(&self) -> Result<Value> {
        let coverage: Vec<Value> = self
            .coverage()?
            .into_iter()
            .map(|c| {
                json!({
                    "account": mask_numbers(&c.account),
                    "first": c.first_date,
                    "last": c.last_date,
                    "transactions": c.transactions,
                    "gaps": c.gaps.iter().take(5).collect::<Vec<_>>(),
                })
            })
            .collect();
        Ok(json!({ "accounts": self.guide_accounts()?, "coverage": coverage }))
    }

    fn guide_categories(&self) -> Result<Value> {
        let queue = self.review_queue()?;
        let groups: Vec<Value> = queue
            .groups
            .iter()
            .take(60)
            .map(|g| {
                json!({
                    "text": mask_numbers(&g.key),
                    "account": mask_numbers(&g.account),
                    "count": g.count,
                    "total": g.total,
                })
            })
            .collect();
        Ok(json!({
            "categorized_percent": queue.categorized_percent,
            "uncategorized_count": queue.uncategorized_count,
            "uncategorized_groups": groups,
            "categories": self.suggestion_categories()?,
        }))
    }

    fn guide_income(&self, today: &str) -> Result<Value> {
        // Deposits in the last 12 months that are not transfers, grouped by
        // wording, account and amount.
        let since = format!("{}{}", year_before(today), &today[4..]);
        let mut stmt = self.conn.prepare(
            "SELECT t.description, a.name, a.mask, t.amount_cents, COUNT(*),
                    MIN(t.date), MAX(t.date), GROUP_CONCAT(CAST(substr(t.date, 9, 2) AS INTEGER)),
                    a.id
             FROM transactions t
             JOIN accounts a ON a.id = t.account_id
             LEFT JOIN categories c ON c.id = t.category_id
             WHERE t.amount_cents > 0 AND t.date >= ?1 AND t.pending = 0
               AND (c.kind IS NULL OR c.kind <> 'transfer')
               AND (t.category_by IS NULL OR t.category_by <> 'transfer')
             GROUP BY lower(t.description), t.account_id, t.amount_cents
             HAVING COUNT(*) >= 2 OR t.amount_cents >= 100000
             ORDER BY COUNT(*) DESC, t.amount_cents DESC
             LIMIT 80",
        )?;
        let deposits: Vec<Value> = stmt
            .query_map(params![since], |r| {
                let description: String = r.get(0)?;
                let account: String = r.get(1)?;
                let mask: Option<String> = r.get(2)?;
                let cents: i64 = r.get(3)?;
                Ok(json!({
                    "text": mask_numbers(&description),
                    "account": account_label(&account, mask.as_deref()),
                    "account_id": r.get::<_, i64>(8)?,
                    "amount": aureum_core::Cents(cents),
                    "times": r.get::<_, i64>(4)?,
                    "first": r.get::<_, String>(5)?,
                    "last": r.get::<_, String>(6)?,
                    "days_of_month": r.get::<_, String>(7)?,
                }))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let labels: HashMap<i64, String> = self
            .accounts()?
            .into_iter()
            .map(|a| (a.id, account_label(&a.name, a.mask.as_deref())))
            .collect();
        let expected: Vec<Value> = self
            .income_streams()?
            .into_iter()
            .map(|s| {
                let account = s.account_id.and_then(|id| labels.get(&id).cloned());
                json!({
                    "name": mask_numbers(&s.name), "payer": mask_numbers(&s.payer),
                    "account": account, "account_id": s.account_id,
                    "min": s.min, "max": s.max, "day": s.day,
                    "start_month": s.start_month, "end_month": s.end_month,
                })
            })
            .collect();
        let income_categories: Vec<String> = self
            .categories()?
            .into_iter()
            .filter(|c| c.kind == "income")
            .map(|c| c.path)
            .collect();
        Ok(json!({
            "repeating_deposits": deposits,
            "expected_payments_already_set_up": expected,
            "income_categories": income_categories,
            "accounts": self.guide_accounts()?,
        }))
    }

    fn guide_budgets(&self, today: &str) -> Result<Value> {
        let month = &today[..7];
        let report = self.budget_report(month)?;
        let budgeted: Vec<Value> = report
            .lines
            .iter()
            .map(|l| json!({"category": l.category, "budget": l.budgeted, "spent_this_month": l.spent}))
            .collect();
        let unbudgeted: Vec<Value> = report
            .unbudgeted
            .iter()
            .map(|l| json!({"category": l.category, "average_month": l.average, "spent_this_month": l.spent}))
            .collect();
        Ok(json!({
            "month": month,
            "budgeted": budgeted,
            "not_budgeted": unbudgeted,
            "categories": self.suggestion_categories()?,
        }))
    }

    fn guide_plan(&self) -> Result<Value> {
        let household = self.household()?;
        let template = self.retirement_template()?;
        let p = &template.plan;
        let people: Vec<Value> = p
            .people
            .iter()
            .map(|x| json!({"id": x.id, "name": mask_numbers(&x.name), "birth_year": x.birth_year}))
            .collect();
        let income: Vec<Value> = p
            .income
            .iter()
            .map(|s| json!({"name": mask_numbers(&s.name), "kind": s.kind, "owner": s.owner, "monthly": s.monthly, "start": s.start, "end": s.end, "rises_with_inflation": s.cola}))
            .collect();
        let accounts: Vec<Value> = p
            .accounts
            .iter()
            .map(|a| json!({"name": mask_numbers(&a.name), "bucket": a.bucket, "stocks_percent": a.stocks_percent}))
            .collect();
        Ok(json!({
            "filing_status": household.filing_status,
            "state": household.state,
            "people": people,
            "income": income,
            "accounts": accounts,
            "monthly_spending": p.monthly_spending,
            "notes_from_aureum": template.notes.iter().map(|n| mask_numbers(n)).collect::<Vec<_>>(),
        }))
    }
}

fn year_before(today: &str) -> String {
    let y: i32 = today[..4].parse().unwrap_or(2026);
    format!("{:04}", y - 1)
}
