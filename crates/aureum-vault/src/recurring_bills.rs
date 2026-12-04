//! Monthly charges detected from settled, categorized expenses.

use crate::{
    Error, Result, Vault, check_date, check_month, due_in, import::day_number,
    income_watch::GRACE_DAYS, lumpy::BILL_OUTFLOWS, merchant_key, next_month,
};
use aureum_core::Cents;
use serde::Serialize;
use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashSet},
};

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct RecurringBill {
    pub key: String,
    pub tracked: bool,
    pub name: String,
    pub category_id: i64,
    pub category: String,
    pub account: String,
    pub last_date: String,
    pub last_amount: Cents,
    pub previous_amount: Cents,
    pub expected_amount: Cents,
    pub next_due_date: String,
    /// `on_track`, `changed` or `overdue`.
    pub status: String,
    pub explanation: String,
    pub times_seen: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct RecurringBillsWatch {
    pub as_of: String,
    pub bills: Vec<RecurringBill>,
    pub monthly_total: Cents,
    pub alerts: usize,
}

struct Payment {
    name: String,
    category: String,
    account: String,
    date: String,
    amount: i64,
}

impl Vault {
    pub fn recurring_bills(&self, today: &str) -> Result<RecurringBillsWatch> {
        check_date(today)?;
        let today_day = day_number(today);
        let tracked: HashSet<String> = self
            .conn
            .prepare("SELECT key FROM tracked_recurring_bills")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut stmt = self.conn.prepare(&format!(
            "SELECT t.merchant, t.description, b.category_id,
                    CASE WHEN p.name IS NULL THEN c.name ELSE p.name || ' / ' || c.name END,
                    a.name, t.date, -sum(b.amount_cents)
             {BILL_OUTFLOWS}
               AND a.kind IN ('checking', 'savings', 'cash', 'credit_card') AND a.archived = 0
               AND t.amount_cents < 0 AND t.date > date(?1, '-200 days') AND t.date <= ?1
             GROUP BY t.id, b.category_id
             ORDER BY t.date, t.id, b.category_id",
        ))?;
        let rows = stmt.query_map([today], |r| {
            Ok((
                r.get::<_, Option<String>>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, i64>(6)?,
            ))
        })?;
        let mut groups: BTreeMap<_, Vec<Payment>> = BTreeMap::new();
        for row in rows {
            let (merchant, description, category_id, category, account, date, amount) = row?;
            let merchant = merchant.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let key = match merchant {
                Some(merchant) => merchant.to_lowercase(),
                None => merchant_key(&description),
            };
            let key = key.split_whitespace().collect::<Vec<_>>().join(" ");
            groups.entry((key, category_id)).or_default().push(Payment {
                name: merchant.unwrap_or(description.trim()).to_owned(),
                category,
                account,
                date,
                amount,
            });
        }

        let mut bills = Vec::new();
        for ((merchant, category_id), payments) in groups {
            let Some(last) = payments.last() else {
                continue;
            };
            let key = format!("{category_id}:{merchant}");
            let tracked = tracked.contains(&key);
            let previous = payments.iter().rev().nth(1).unwrap_or(last);
            // shortcut: use the latest uninterrupted cadence, revisit if one merchant needs several schedules.
            let times_seen = 1 + payments
                .windows(2)
                .rev()
                .take_while(|pair| {
                    (25..=35).contains(&(day_number(&pair[1].date) - day_number(&pair[0].date)))
                })
                .count();
            if times_seen < 2 && !tracked {
                continue;
            }
            let month = next_month(&last.date[..7]);
            check_month(&month)?;
            let day = last.date[8..].parse().expect("validated transaction date");
            let next_due_date = due_in(&month, day);
            let change = last.amount - previous.amount;
            let (status, explanation) = if today_day > day_number(&next_due_date) + GRACE_DAYS {
                (
                    "overdue",
                    format!(
                        "Expected about {next_due_date}. The last settled charge was {}.",
                        last.date
                    ),
                )
            } else if change.abs() > previous.amount / 10 {
                let direction = if change > 0 { "rose" } else { "fell" };
                (
                    "changed",
                    format!(
                        "Last charge {direction} by {}. Next expected about {next_due_date}.",
                        Cents(change.abs()).usd()
                    ),
                )
            } else {
                ("on_track", format!("Next expected about {next_due_date}."))
            };
            bills.push(RecurringBill {
                key,
                tracked,
                name: last.name.clone(),
                category_id,
                category: last.category.clone(),
                account: last.account.clone(),
                last_date: last.date.clone(),
                last_amount: Cents(last.amount),
                previous_amount: Cents(previous.amount),
                expected_amount: Cents(last.amount),
                next_due_date,
                status: status.into(),
                explanation,
                times_seen,
            });
        }
        bills.sort_by_key(|bill| (bill.next_due_date.clone(), Reverse(bill.expected_amount)));
        let monthly_total = bills
            .iter()
            .try_fold(Cents::ZERO, |total, bill| {
                total.checked_add(bill.expected_amount)
            })
            .ok_or_else(|| Error::Invalid("The monthly bill total is too large.".into()))?;
        Ok(RecurringBillsWatch {
            as_of: today.to_owned(),
            monthly_total,
            alerts: bills
                .iter()
                .filter(|bill| bill.status != "on_track")
                .count(),
            bills,
        })
    }
}
