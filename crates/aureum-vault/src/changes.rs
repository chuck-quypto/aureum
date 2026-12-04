//! What changed: the short list of things that need a look, each pointing
//! to the page where it is dealt with.

use crate::{Result, Vault};
use aureum_core::Cents;
use rusqlite::params;
use serde::Serialize;

const SEEN_KEY: &str = "what_changed_seen";
/// A synced account with nothing newer than this many days is stale.
const STALE_DAYS: i64 = 7;
/// Days of history checked for unusual charges and balance jumps.
const WINDOW_DAYS: i64 = 45;
/// Days a balance change gets for its transactions to land. A payment from
/// checking to a card can post days apart from the balance that counts it,
/// so a gap is only reported once the account has synced this long after
/// it and nothing nearby has made up the difference.
const SETTLE_DAYS: i64 = 10;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ChangeItem {
    /// `merchants`, `unusual`, `income`, `stale`, `balance_jump` or `categories`.
    pub kind: String,
    pub title: String,
    pub detail: String,
    /// The page that deals with it.
    pub page: String,
    /// When it happened, if it has a date.
    pub date: Option<String>,
    /// Happened after the last visit to the list.
    pub new: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct WhatChanged {
    /// The day the list was last marked as seen.
    pub since: Option<String>,
    pub items: Vec<ChangeItem>,
    pub new_count: usize,
}

fn money(cents: i64) -> String {
    Cents(cents).usd()
}

impl Vault {
    pub fn mark_changes_seen(&mut self, today: &str) -> Result<()> {
        crate::check_date(today)?;
        self.meta_set(SEEN_KEY, today)
    }

    pub fn what_changed(&self, today: &str) -> Result<WhatChanged> {
        crate::check_date(today)?;
        let since = self.meta_get(SEEN_KEY)?;
        let mut items = Vec::new();
        let item = |kind: &str, title: String, detail: String, page: &str, date: Option<String>| {
            let new = match (&date, &since) {
                (Some(d), Some(s)) => d > s,
                (_, None) => true,
                (None, Some(_)) => false,
            };
            ChangeItem {
                kind: kind.into(),
                title,
                detail,
                page: page.into(),
                date,
                new,
            }
        };

        // Payments the owner set up that haven't come this month or last.
        let this_month = &today[..7];
        let last_month = crate::previous_month(this_month);
        for month in [last_month.as_str(), this_month] {
            for s in self
                .everyday_income(month, today)?
                .streams
                .into_iter()
                .filter(|s| s.status == "late")
            {
                let late_from: String = self.conn.query_row(
                    "SELECT date(?1, ?2)",
                    params![s.due, format!("+{} days", s.stream.window_days + 3)],
                    |r| r.get(0),
                )?;
                items.push(item(
                    "income",
                    format!("{} hasn't been placed for {month}", s.stream.name),
                    format!(
                        "It was due around {} ({} to {}). If it came with other wording or a different amount, it's in the deposits nothing placed on Budgets > Two budgets; otherwise check with the payer.",
                        s.due,
                        money(s.stream.min.0),
                        money(s.stream.max.0)
                    ),
                    "budgets",
                    Some(late_from),
                ));
            }
        }

        // SimpleFIN copies the unlock repair couldn't merge.
        if let Some(left) = self.meta_get(crate::accounts::DUPLICATES_KEY)? {
            for entry in serde_json::from_str::<Vec<String>>(&left).unwrap_or_default() {
                let (name, reason) = entry.split_once(": ").unwrap_or((&entry, ""));
                items.push(item(
                    "sync",
                    format!("{name} has a second copy from SimpleFIN"),
                    format!(
                        "Aureum couldn't merge it automatically. {reason} Merge the copy into {name} on the Accounts page."
                    ),
                    "accounts",
                    None,
                ));
            }
        }

        // Expected income that is late or different.
        for s in self
            .income_watch(today)?
            .streams
            .into_iter()
            .filter(|s| s.status != "on_track")
        {
            // A late payment is new from the day it became late, not its due date.
            let date = if s.status == "late" {
                self.conn.query_row(
                    "SELECT date(?1, ?2)",
                    params![
                        s.next_date,
                        format!("+{} days", crate::income_watch::GRACE_DAYS + 1)
                    ],
                    |r| r.get::<_, String>(0),
                )?
            } else {
                s.last_date.clone()
            };
            items.push(item(
                "income",
                format!(
                    "{} is {}",
                    s.name,
                    if s.status == "late" {
                        "late"
                    } else {
                        "different"
                    }
                ),
                s.explanation,
                "budgets",
                Some(date),
            ));
        }

        // Synced accounts that have gone quiet.
        let accounts = self.accounts()?;
        let cutoff: String = self.conn.query_row(
            "SELECT date(?1, ?2)",
            params![today, format!("-{STALE_DAYS} days")],
            |r| r.get(0),
        )?;
        for a in accounts
            .iter()
            .filter(|a| !a.archived && !a.sources.is_empty())
        {
            let newest = [a.balance_as_of.as_deref(), a.last_date.as_deref()]
                .into_iter()
                .flatten()
                .max()
                .map(|d| d[..10.min(d.len())].to_owned());
            if newest.as_deref().is_none_or(|d| d < cutoff.as_str()) {
                items.push(item(
                    "stale",
                    format!("{} hasn't synced", a.name),
                    match &newest {
                        Some(d) => format!(
                            "Nothing newer than {d}. Check the connection on the Import page."
                        ),
                        None => "No balance or transactions yet.".into(),
                    },
                    "import",
                    // New from the day it went stale, not the day of its last data.
                    Some(match &newest {
                        Some(d) => self.conn.query_row(
                            "SELECT date(?1, ?2)",
                            params![d, format!("+{STALE_DAYS} days")],
                            |r| r.get::<_, String>(0),
                        )?,
                        None => today.to_owned(),
                    }),
                ));
            }
        }

        // Balance changes the transactions don't explain.
        let window: String = self.conn.query_row(
            "SELECT date(?1, ?2)",
            params![today, format!("-{WINDOW_DAYS} days")],
            |r| r.get(0),
        )?;
        let mut jumps = self.conn.prepare(
            "WITH b AS (
                SELECT b.account_id, b.as_of, b.balance_cents,
                       lag(b.as_of) OVER (PARTITION BY b.account_id ORDER BY b.as_of) AS prev_as_of,
                       lag(b.balance_cents) OVER (PARTITION BY b.account_id ORDER BY b.as_of) AS prev_cents
                FROM balances b)
             SELECT a.id, a.name, a.kind, b.as_of, b.prev_as_of, b.balance_cents - b.prev_cents,
                    b.prev_cents,
                    COALESCE((SELECT sum(t.amount_cents) FROM transactions t
                              WHERE t.account_id = b.account_id AND t.pending = 0
                                AND t.date > b.prev_as_of AND t.date <= b.as_of), 0)
             FROM b JOIN accounts a ON a.id = b.account_id AND a.archived = 0
             WHERE b.prev_as_of IS NOT NULL AND b.as_of > ?1
             ORDER BY a.name, a.id, b.as_of",
        )?;
        let rows = jumps.query_map(params![window], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, i64>(6)?,
                r.get::<_, i64>(7)?,
            ))
        })?;
        type JumpRow = (i64, String, String, String, String, i64, i64, i64);
        let rows: Vec<JumpRow> = rows.collect::<rusqlite::Result<_>>()?;
        let day = |d: &str| crate::import::day_number(d);
        for (i, (id, name, kind, as_of, prev, change, prev_cents, explained)) in
            rows.iter().enumerate()
        {
            let bank = matches!(kind.as_str(), "checking" | "savings");
            let investment = matches!(kind.as_str(), "brokerage" | "retirement");
            let unexplained = change - explained;
            let gap = |r: &JumpRow| r.5 - r.7;
            // This account's intervals within SETTLE_DAYS either side.
            let near = |j: usize| {
                rows.get(j)
                    .is_some_and(|o| o.0 == *id && (day(&o.3) - day(as_of)).abs() <= SETTLE_DAYS)
            };
            let mut from = i;
            while from > 0 && near(from - 1) {
                from -= 1;
            }
            let mut to = i;
            while near(to + 1) {
                to += 1;
            }
            // A transaction that lands a few days before or after the
            // balance that counts it leaves a gap a nearby interval undoes:
            // some run of neighbouring intervals around this one adds up.
            let undone = (from..=i)
                .any(|a| (i..=to).any(|b| (rows[a..=b].iter().map(gap).sum::<i64>()).abs() <= 100));
            // Wait until the source has reported well past this balance.
            let newest = rows
                .iter()
                .filter(|o| o.0 == *id)
                .map(|o| day(&o.3))
                .max()
                .unwrap_or(0);
            let settled = newest - day(as_of) >= SETTLE_DAYS;
            let flagged = if bank {
                settled
                    && !undone
                    && unexplained.abs() > 100
                    && unexplained.abs() * 100 > prev_cents.abs().max(1)
            } else if investment {
                *explained == 0 && change.abs() * 100 > prev_cents.abs().max(1) * 15
            } else {
                false
            };
            if flagged {
                items.push(item(
                    "balance_jump",
                    format!("{name} moved {} with nothing to explain it", money(*change)),
                    format!(
                        "Between {prev} and {as_of} the balance changed by {}, but its transactions add up to {}. It may be a sync glitch or a missing transaction.",
                        money(*change),
                        money(*explained)
                    ),
                    "accounts",
                    Some(as_of.clone()),
                ));
            }
        }

        // Charges far bigger than the payee's usual, or a big first one.
        let mut unusual = self.conn.prepare(
            "SELECT t.date, COALESCE(t.merchant, t.description), -t.amount_cents,
                    (SELECT count(*) FROM transactions o
                     WHERE o.account_id IN (SELECT id FROM accounts) AND o.amount_cents < 0 AND o.id != t.id
                       AND o.date < t.date
                       AND lower(COALESCE(o.merchant, o.description)) = lower(COALESCE(t.merchant, t.description))),
                    (SELECT avg(-o.amount_cents) FROM transactions o
                     WHERE o.amount_cents < 0 AND o.id != t.id AND o.date < t.date
                       AND lower(COALESCE(o.merchant, o.description)) = lower(COALESCE(t.merchant, t.description)))
             FROM transactions t
             JOIN accounts a ON a.id = t.account_id AND a.kind NOT IN ('brokerage', 'retirement', 'income_stream')
             LEFT JOIN categories c ON c.id = t.category_id
             WHERE t.amount_cents <= -5000 AND t.date > ?1 AND t.pending = 0
               AND COALESCE(c.kind, 'expense') = 'expense'
             ORDER BY t.date",
        )?;
        let rows = unusual.query_map(params![window], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, Option<f64>>(4)?,
            ))
        })?;
        for row in rows {
            let (date, name, amount, before, average) = row?;
            let detail = match average {
                Some(avg) if before >= 3 && amount as f64 >= avg * 3.0 => Some(format!(
                    "{} on {date}, against a usual {}.",
                    money(amount),
                    money(avg.round() as i64)
                )),
                None if amount >= 50_000 => Some(format!(
                    "{} on {date}, the first charge from this payee.",
                    money(amount)
                )),
                _ => None,
            };
            if let Some(detail) = detail {
                items.push(item(
                    "unusual",
                    format!("Unusual charge from {name}"),
                    detail,
                    "transactions",
                    Some(date),
                ));
            }
        }

        // Merchants still waiting for a category.
        let queue = self.review_queue()?;
        if queue.uncategorized_count > 0 {
            items.push(item(
                "merchants",
                format!(
                    "{} transaction{} to categorize",
                    queue.uncategorized_count,
                    if queue.uncategorized_count == 1 {
                        ""
                    } else {
                        "s"
                    }
                ),
                format!(
                    "From {} merchant{}; {}% of spending is categorized.",
                    queue.groups.len(),
                    if queue.groups.len() == 1 { "" } else { "s" },
                    queue.categorized_percent
                ),
                "review",
                queue.groups.iter().map(|g| g.last_date.clone()).max(),
            ));
        }

        // Category health proposals.
        let proposals = self.category_health(&today[..7])?;
        if !proposals.is_empty() {
            items.push(item(
                "categories",
                format!(
                    "{} suggested change{} to your categories",
                    proposals.len(),
                    if proposals.len() == 1 { "" } else { "s" }
                ),
                proposals
                    .iter()
                    .take(2)
                    .map(|p| p.reason.clone())
                    .collect::<Vec<_>>()
                    .join(" "),
                "categories",
                None,
            ));
        }

        items.sort_by(|a, b| b.new.cmp(&a.new).then(b.date.cmp(&a.date)));
        Ok(WhatChanged {
            new_count: items.iter().filter(|i| i.new).count(),
            since,
            items,
        })
    }
}
