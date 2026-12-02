//! Watching recurring income: each monthly deposit (Social Security, a
//! pension, a deferred-compensation payout), whether this month's came,
//! and whether the amount changed.

use crate::{Result, Vault, check_month, due_in, import::day_number, next_month};
use aureum_core::Cents;
use rusqlite::params;
use serde::Serialize;
use std::collections::BTreeMap;

/// Deposits within this share of each other are the same payment.
const SAME_PAYMENT: f64 = 0.05;
/// An established payment can change this much and still be the same one.
const ESTABLISHED_CHANGE: f64 = 0.25;
/// A change bigger than this share is worth a look (a COLA, a new
/// withholding amount, a stopped payment).
const CHANGED: f64 = 0.01;
/// Days after the usual date before a payment counts as late.
pub(crate) const GRACE_DAYS: i64 = 5;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct WatchedIncome {
    pub name: String,
    pub category: String,
    pub account: String,
    pub last_date: String,
    pub last_amount: Cents,
    /// The payment before the last one.
    pub previous_amount: Cents,
    /// When the next one should arrive.
    pub next_date: String,
    /// `on_track`, `changed` or `late`.
    pub status: String,
    pub explanation: String,
    pub times_seen: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct UpcomingIncome {
    pub name: String,
    pub start: String,
    pub end: Option<String>,
    pub monthly: Cents,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct IncomeWatch {
    pub as_of: String,
    pub streams: Vec<WatchedIncome>,
    /// The last payment of each, together.
    pub monthly_total: Cents,
    /// Streams in the newest retirement plan that have not started.
    pub upcoming: Vec<UpcomingIncome>,
    /// How many are late or changed.
    pub alerts: usize,
}

struct Deposit {
    day: i64,
    date: String,
    amount: i64,
    category: String,
    account: String,
}

fn usd(cents: i64) -> String {
    let c = Cents(cents.abs()).to_string();
    format!("{}${c}", if cents < 0 { "-" } else { "" })
}

impl Vault {
    /// Monthly income deposits from the last 200 days and how each stands on `today`.
    pub fn income_watch(&self, today: &str) -> Result<IncomeWatch> {
        crate::check_date(today)?;
        let today_day = day_number(today);
        let mut stmt = self.conn.prepare(
            "SELECT lower(trim(COALESCE(t.merchant, t.description))), COALESCE(t.merchant, t.description),
                    CAST(julianday(t.date) - 2440587.5 AS INTEGER), t.date, t.amount_cents,
                    CASE WHEN p.name IS NULL THEN c.name ELSE p.name || ' / ' || c.name END, a.name
             FROM transactions t
             JOIN accounts a ON a.id = t.account_id AND a.kind IN ('checking', 'savings', 'cash')
             JOIN categories c ON c.id = t.category_id AND c.kind = 'income'
             LEFT JOIN categories p ON p.id = c.parent_id
             WHERE t.amount_cents > 0 AND t.pending = 0
               AND t.date > date(?1, '-200 days') AND t.date <= ?1
             ORDER BY t.date, t.id",
        )?;
        let mut by_payee: BTreeMap<String, (String, Vec<Deposit>)> = BTreeMap::new();
        let rows = stmt.query_map(params![today], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                Deposit {
                    day: r.get(2)?,
                    date: r.get(3)?,
                    amount: r.get(4)?,
                    category: r.get(5)?,
                    account: r.get(6)?,
                },
            ))
        })?;
        for row in rows {
            let (key, name, d) = row?;
            by_payee
                .entry(key)
                .or_insert_with(|| (name, Vec::new()))
                .1
                .push(d);
        }

        let mut streams = Vec::new();
        for (name, deposits) in by_payee.into_values() {
            // One payer can send several payments a month (two Social
            // Security benefits, two pensions); tell them apart by amount.
            let mut runs: Vec<Vec<Deposit>> = Vec::new();
            for d in deposits {
                // The run whose last payment is nearest in amount, at least
                // 20 days back: within 5% for any run, or within 25% for an
                // established one (a raise, a new withholding).
                let off = |run: &Vec<Deposit>| {
                    let last = run.last().expect("runs are never empty");
                    let share = (d.amount - last.amount).abs() as f64 / last.amount.max(1) as f64;
                    let allowed = if run.len() >= 2 {
                        ESTABLISHED_CHANGE
                    } else {
                        SAME_PAYMENT
                    };
                    (d.day - last.day >= 20 && share <= allowed).then_some(share)
                };
                let best = runs
                    .iter_mut()
                    .filter_map(|r| off(r).map(|share| (share, r)))
                    .min_by(|a, b| a.0.total_cmp(&b.0));
                match best.map(|(_, r)| r) {
                    Some(run) => run.push(d),
                    None => runs.push(vec![d]),
                }
            }
            let several = runs.iter().filter(|r| r.len() >= 3).count() > 1;
            for run in runs.into_iter().filter(|r| r.len() >= 3) {
                let gaps: Vec<i64> = run.windows(2).map(|w| w[1].day - w[0].day).collect();
                // Monthly at least twice; a missed or late payment in between is
                // kept, and shows as late until the stream resumes.
                let monthly = gaps.iter().filter(|g| (24..=38).contains(*g)).count();
                if monthly < 2 || gaps.iter().any(|g| *g < 20 || *g > 100) {
                    continue;
                }
                let last = run.last().expect("three or more");
                let prev = &run[run.len() - 2];
                let next = next_month(&last.date[..7]);
                check_month(&next)?;
                let next_date = due_in(
                    &next,
                    last.date[8..].parse().expect("validated deposit date"),
                );
                let change = last.amount - prev.amount;
                let (status, explanation) = if today_day > day_number(&next_date) + GRACE_DAYS {
                    (
                        "late",
                        format!(
                            "Expected about {next_date}; nothing has come in since {}.",
                            last.date
                        ),
                    )
                } else if (change.abs() as f64) > prev.amount as f64 * CHANGED {
                    (
                        "changed",
                        format!(
                            "{} by {} from the payment before ({}).",
                            if change > 0 { "Up" } else { "Down" },
                            usd(change.abs()),
                            usd(prev.amount)
                        ),
                    )
                } else {
                    ("on_track", format!("Next about {next_date}."))
                };
                streams.push(WatchedIncome {
                    name: if several {
                        format!("{name} ({})", usd(last.amount))
                    } else {
                        name.clone()
                    },
                    category: last.category.clone(),
                    account: last.account.clone(),
                    last_date: last.date.clone(),
                    last_amount: Cents(last.amount),
                    previous_amount: Cents(prev.amount),
                    next_date,
                    status: status.into(),
                    explanation,
                    times_seen: run.len(),
                });
            }
        }
        streams.sort_by_key(|s| std::cmp::Reverse(s.last_amount.0));
        // Once the owner lists the payments they expect, the Everyday income
        // panel tracks them; guessing runs from categories here as well
        // would report the same payments twice, and wrongly.
        let listed: bool =
            self.conn
                .query_row("SELECT EXISTS (SELECT 1 FROM income_streams)", [], |r| {
                    r.get(0)
                })?;
        if listed {
            streams.clear();
        }

        let this_month = &today[..7];
        let upcoming = self
            .active_retirement_plan()?
            .map(|p| {
                p.plan
                    .income
                    .into_iter()
                    .filter(|s| s.start.as_str() > this_month)
                    .map(|s| UpcomingIncome {
                        name: s.name,
                        start: s.start,
                        end: s.end,
                        monthly: s.monthly,
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(IncomeWatch {
            as_of: today.to_owned(),
            monthly_total: Cents(streams.iter().map(|s| s.last_amount.0).sum()),
            alerts: streams.iter().filter(|s| s.status != "on_track").count(),
            streams,
            upcoming,
        })
    }
}
