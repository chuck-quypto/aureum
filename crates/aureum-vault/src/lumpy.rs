//! Bills that come a few times a year (insurance, property tax, a yearly
//! subscription), found in the history so each can be spread over the
//! months with a set-aside.

use crate::{Result, Vault, date_from_days, import::day_number};
use aureum_core::Cents;
use rusqlite::params;
use serde::Serialize;
use std::collections::BTreeMap;

/// Skip bills smaller than this a year; spreading them is not worth a line.
const MIN_YEARLY: i64 = 10_000;

/// (months, shortest gap, longest gap) in days.
const PERIODS: [(i64, i64, i64); 3] = [(3, 80, 101), (6, 165, 200), (12, 340, 390)];

/// Settled expense outflows from the bank ledger, with split categories.
pub(crate) const BILL_OUTFLOWS: &str = "
    FROM bank_ledger b
    JOIN transactions t ON t.id = b.transaction_id
    JOIN accounts a ON a.id = b.account_id
    JOIN categories c ON c.id = b.category_id AND c.kind = 'expense'
    LEFT JOIN categories p ON p.id = c.parent_id
    WHERE b.amount_cents < 0 AND b.pending = 0";

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct LumpyBill {
    pub name: String,
    pub category_id: i64,
    pub category: String,
    /// 3, 6 or 12.
    pub period_months: i64,
    pub times_paid: usize,
    pub last_date: String,
    /// Spent, as a positive amount.
    pub last_amount: Cents,
    /// About when the next one is due.
    pub next_due: String,
    /// The last amount spread over the months between bills, rounded up
    /// to whole dollars.
    pub monthly: Cents,
    /// Other spending in the same category over the last year. A set-aside
    /// works on the whole category, so it would take that in too.
    pub other_in_category: Cents,
    /// The set-aside that already covers the category, if any.
    pub set_aside: Option<String>,
    /// What that set-aside holds now.
    pub reserve: Option<Cents>,
    /// The next bill of every bill sharing that set-aside, together.
    pub reserve_needed: Option<Cents>,
    /// The set-aside holds at least `reserve_needed`.
    pub funded: Option<bool>,
}

pub(crate) struct Payment {
    pub day: i64,
    pub date: String,
    pub amount: i64,
}

/// The period in months when every gap between payments fits one, the
/// amounts stay within a factor of two, and the bill has not stopped.
pub(crate) fn period_of(payments: &[Payment], today: i64) -> Option<i64> {
    if payments.len() < 2 {
        return None;
    }
    let gaps: Vec<i64> = payments.windows(2).map(|w| w[1].day - w[0].day).collect();
    let (months, _, longest) = PERIODS
        .iter()
        .copied()
        .find(|(_, lo, hi)| gaps.iter().all(|g| (lo..=hi).contains(&g)))?;
    let (min, max) = payments.iter().fold((i64::MAX, 0), |(lo, hi), p| {
        (lo.min(p.amount), hi.max(p.amount))
    });
    let last = payments.last()?;
    (max <= 2 * min && today - last.day <= longest + 45).then_some(months)
}

impl Vault {
    /// Bills paid every 3, 6 or 12 months, largest yearly cost first.
    pub fn lumpy_bills(&self, today: &str) -> Result<Vec<LumpyBill>> {
        crate::check_date(today)?;
        let today_day = day_number(today);
        let mut stmt = self.conn.prepare(&format!(
            "SELECT lower(trim(COALESCE(t.merchant, t.description))), COALESCE(t.merchant, t.description),
                    b.category_id,
                    CASE WHEN p.name IS NULL THEN c.name ELSE p.name || ' / ' || c.name END,
                    CAST(julianday(b.date) - 2440587.5 AS INTEGER), b.date, -b.amount_cents
             {BILL_OUTFLOWS}
               AND t.date <= ?1
               AND COALESCE(t.big_ticket, CASE COALESCE(c.tier, p.tier) WHEN 'big_ticket' THEN 1 ELSE 0 END) = 0
             ORDER BY b.date, t.id",
        ))?;
        type Key = (String, i64);
        let mut groups: BTreeMap<Key, (String, String, Vec<Payment>)> = BTreeMap::new();
        let rows = stmt.query_map([today], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, i64>(6)?,
            ))
        })?;
        for row in rows {
            let (key, name, category_id, category, day, date, amount) = row?;
            groups
                .entry((key, category_id))
                .or_insert_with(|| (name, category, Vec::new()))
                .2
                .push(Payment { day, date, amount });
        }

        let mut other = self.conn.prepare(
            "SELECT COALESCE(-sum(b.amount_cents), 0) FROM bank_ledger b
             JOIN transactions t ON t.id = b.transaction_id
             WHERE b.category_id = ?1 AND b.amount_cents < 0
               AND b.date > date(?2, '-1 year') AND b.date <= ?2
               AND lower(trim(COALESCE(t.merchant, t.description))) != ?3",
        )?;
        let set_asides: Vec<(i64, String, Cents)> = self
            .virtual_schedules()?
            .into_iter()
            .filter(|s| {
                s.schedule.kind == "set_aside"
                    && s.schedule
                        .end_month
                        .as_deref()
                        .is_none_or(|end| end >= &today[..7])
            })
            .map(|s| (s.schedule.category_id, s.schedule.name, s.reserve))
            .collect();

        let mut bills = Vec::new();
        for ((key, category_id), (name, category, payments)) in groups {
            let Some(months) = period_of(&payments, today_day) else {
                continue;
            };
            let last = payments.last().expect("two or more payments");
            if last.amount * 12 / months < MIN_YEARLY {
                continue;
            }
            let per_month = (last.amount + months * 100 - 1) / (months * 100) * 100;
            let other_in_category: i64 =
                other.query_row(params![category_id, today, key], |r| r.get(0))?;
            let covering = set_asides.iter().find(|s| s.0 == category_id);
            bills.push(LumpyBill {
                name,
                category_id,
                category,
                period_months: months,
                times_paid: payments.len(),
                last_date: last.date.clone(),
                last_amount: Cents(last.amount),
                next_due: date_from_days(last.day + months * 365 / 12),
                monthly: Cents(per_month),
                other_in_category: Cents(other_in_category),
                set_aside: covering.map(|s| s.1.clone()),
                reserve: covering.map(|s| s.2),
                reserve_needed: None,
                funded: None,
            });
        }
        // Bills in one category share its set-aside, so judge them together.
        let needed: Vec<Option<i64>> = bills
            .iter()
            .map(|b| {
                b.set_aside.as_ref().map(|_| {
                    bills
                        .iter()
                        .filter(|o| o.category_id == b.category_id)
                        .map(|o| o.last_amount.0)
                        .sum()
                })
            })
            .collect();
        for (b, n) in bills.iter_mut().zip(needed) {
            b.reserve_needed = n.map(Cents);
            b.funded = n.zip(b.reserve).map(|(n, r)| r.0 >= n);
        }
        bills.sort_by_key(|b| std::cmp::Reverse(b.last_amount.0 * 12 / b.period_months));
        Ok(bills)
    }
}

#[cfg(test)]
// Amounts are written dollars_cents, as 1_200_00.
#[allow(clippy::inconsistent_digit_grouping)]
mod tests {
    use super::*;

    fn pay(day: i64, amount: i64) -> Payment {
        Payment {
            day,
            date: date_from_days(day),
            amount,
        }
    }

    #[test]
    fn periods_come_from_the_gaps() {
        let yearly = [pay(0, 1_200_00), pay(366, 1_300_00)];
        assert_eq!(period_of(&yearly, 400), Some(12));
        let twice = [pay(0, 900_00), pay(182, 900_00), pay(365, 950_00)];
        assert_eq!(period_of(&twice, 400), Some(6));
        let quarterly = [pay(0, 300_00), pay(91, 300_00), pay(182, 300_00)];
        assert_eq!(period_of(&quarterly, 200), Some(3));
    }

    #[test]
    fn monthly_mixed_stopped_and_jumpy_bills_are_not_lumpy() {
        let monthly = [pay(0, 50_00), pay(30, 50_00), pay(61, 50_00)];
        assert_eq!(period_of(&monthly, 70), None);
        let mixed = [pay(0, 500_00), pay(91, 500_00), pay(456, 500_00)];
        assert_eq!(period_of(&mixed, 460), None);
        let stopped = [pay(0, 500_00), pay(365, 500_00)];
        assert_eq!(period_of(&stopped, 365 + 500), None);
        let jumpy = [pay(0, 100_00), pay(365, 900_00)];
        assert_eq!(period_of(&jumpy, 400), None);
        assert_eq!(period_of(&[pay(0, 500_00)], 10), None);
    }
}
