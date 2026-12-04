//! Scheduled cash movements and the end-of-day balance they imply.

use crate::{
    Error, Result, Vault, check_date, check_month, date_from_days, due_in,
    import::day_number,
    income_streams::{biweekly_dates, in_months, payment_due},
    invalid, month_end, next_month,
};
use aureum_core::Cents;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CashForecast {
    pub as_of: String,
    pub horizon_days: u32,
    pub cushion: Cents,
    pub starting_balance: Cents,
    pub ending_balance: Cents,
    pub lowest_balance: Cents,
    pub lowest_date: String,
    pub below_cushion_days: u32,
    pub first_below_cushion_date: Option<String>,
    pub expected_inflows: Cents,
    /// A positive expense total.
    pub expected_outflows: Cents,
    pub net_change: Cents,
    pub daily_points: Vec<ForecastDay>,
    pub events: Vec<ForecastEvent>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ForecastDay {
    pub date: String,
    pub delta: Cents,
    pub balance: Cents,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ForecastEvent {
    pub date: String,
    /// `income`, `monthly_bill` or `lumpy_bill`.
    pub kind: String,
    pub name: String,
    pub category: String,
    /// Signed cash movement, serialized as a decimal USD string.
    pub amount_cents: Cents,
    pub running_balance: Cents,
}

impl ForecastEvent {
    fn new(date: String, kind: &str, name: String, category: String, amount_cents: Cents) -> Self {
        Self {
            date,
            kind: kind.into(),
            name,
            category,
            amount_cents,
            running_balance: Cents::ZERO,
        }
    }

    fn monthly(self, day: i64, today: &str, end: &str, events: &mut Vec<Self>) {
        let mut month = self.date[..7].to_owned();
        let last_month = &end[..7];
        while month.as_str() <= last_month {
            let date = due_in(&month, day);
            if date.as_str() > today && date.as_str() <= end {
                events.push(Self {
                    date,
                    ..self.clone()
                });
            }
            if month == last_month {
                break;
            }
            month = next_month(&month);
        }
    }
}

fn amount_overflow() -> Error {
    Error::Invalid("Projected cash amounts are too large.".into())
}

fn add(a: Cents, b: Cents) -> Result<Cents> {
    a.checked_add(b).ok_or_else(amount_overflow)
}

impl Vault {
    /// Projects known events starting tomorrow, using the latest liquid account
    /// balances recorded on or before `today`.
    pub fn cash_forecast(
        &self,
        today: &str,
        days: u32,
        cushion_cents: i64,
    ) -> Result<CashForecast> {
        check_date(today)?;
        if !(1..=365).contains(&days) {
            return invalid("Choose a forecast between 1 and 365 days.");
        }
        if cushion_cents < 0 {
            return invalid("The safety cushion must be zero or more.");
        }
        let today_day = day_number(today);
        let end = date_from_days(today_day + i64::from(days));
        check_date(&end)?;
        let cushion = Cents(cushion_cents);

        let mut stmt = self.conn.prepare(
            "SELECT a.id, (SELECT balance_cents FROM balances
                     WHERE account_id = a.id AND as_of <= ?1 ORDER BY as_of DESC LIMIT 1)
             FROM accounts a
             WHERE a.archived = 0 AND a.kind IN ('checking', 'savings', 'cash')",
        )?;
        let mut liquid_accounts = Vec::new();
        let mut starting_balance = Cents::ZERO;
        let mut missing_balances = 0;
        for row in stmt.query_map([today], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?))
        })? {
            let (id, balance) = row?;
            liquid_accounts.push(id);
            match balance {
                Some(balance) => starting_balance = add(starting_balance, Cents(balance))?,
                None => missing_balances += 1,
            }
        }

        let mut events = Vec::new();
        // Income Watch suppresses inferred deposits once payments are explicitly listed.
        let mut last_payment = self.conn.prepare(
            "SELECT account_id, date, amount_cents
             FROM transactions
             WHERE income_stream_id = ?1 AND income_stream_extra = 0 AND pending = 0 AND date <= ?2
             ORDER BY date DESC, id DESC LIMIT 1",
        )?;
        let mut cash_streams = Vec::new();
        let listed = self.income_streams()?;
        for stream in &listed {
            let last: Option<(i64, String, i64)> = last_payment
                .query_row(params![stream.id, today], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .optional()?;
            let destination = stream
                .account_id
                .or_else(|| last.as_ref().map(|(id, _, _)| *id));
            if !destination.is_some_and(|id| liquid_accounts.contains(&id)) {
                continue;
            }
            cash_streams.push(stream);
            let this_month = &today[..7];
            let anchor = stream.biweekly_anchor.as_deref();
            let scheduled_date = last
                .as_ref()
                .map(|(_, date, _)| payment_due(date, stream.day, anchor));
            let through = stream
                .end_month
                .as_deref()
                .map(month_end)
                .unwrap_or_else(|| end.clone());
            let amount = last
                .map(|(_, _, amount)| Cents(amount))
                .filter(|amount| (stream.min..=stream.max).contains(amount))
                .unwrap_or(stream.min);
            let category = stream.category.as_deref().unwrap_or("Expected income");
            if let Some(anchor) = anchor {
                let start = stream
                    .start_month
                    .as_deref()
                    .unwrap_or(this_month)
                    .max(this_month);
                let first = (day_number(&format!("{start}-01")) - 1)
                    .max(today_day)
                    .max(scheduled_date.as_deref().map_or(today_day, day_number))
                    + 1;
                events.extend(
                    biweekly_dates(anchor, &date_from_days(first), end.as_str().min(&through)).map(
                        |date| {
                            ForecastEvent::new(
                                date,
                                "income",
                                stream.name.clone(),
                                category.into(),
                                amount,
                            )
                        },
                    ),
                );
                continue;
            }
            let paid_month = scheduled_date.as_deref().map(|date| &date[..7]);
            if paid_month.is_some_and(|month| month >= &end[..7]) {
                continue;
            }
            let after_last = paid_month.map(next_month);
            let start = stream
                .start_month
                .as_deref()
                .unwrap_or(this_month)
                .max(after_last.as_deref().unwrap_or(this_month))
                .max(this_month);
            ForecastEvent::new(
                due_in(start, stream.day),
                "income",
                stream.name.clone(),
                category.into(),
                amount,
            )
            .monthly(stream.day, today, end.as_str().min(&through), &mut events);
        }
        let watch = self.income_watch(today)?;
        for stream in watch
            .streams
            .into_iter()
            .filter(|s| matches!(s.status.as_str(), "on_track" | "changed"))
        {
            let day = stream.last_date[8..]
                .parse()
                .expect("validated deposit date");
            ForecastEvent::new(
                stream.next_date,
                "income",
                stream.name,
                stream.category,
                stream.last_amount,
            )
            .monthly(day, today, &end, &mut events);
        }
        let mut planned = Vec::new();
        for stream in watch.upcoming.into_iter().filter(|s| s.monthly.0 > 0) {
            check_month(&stream.start)?;
            let through = if let Some(month) = stream.end {
                check_month(&month)?;
                month_end(&month).min(end.clone())
            } else {
                end.clone()
            };
            // Retirement plans specify a start month, so use its first day.
            ForecastEvent::new(
                format!("{}-01", stream.start),
                "income",
                stream.name,
                "Planned income".into(),
                stream.monthly,
            )
            .monthly(1, today, &through, &mut planned);
        }
        for event in planned {
            if !cash_streams.iter().any(|payment| {
                payment.name.eq_ignore_ascii_case(&event.name)
                    && in_months(payment, &event.date[..7])
            }) {
                events.push(event);
            }
        }
        for bill in self.recurring_bills(today)?.bills {
            let day = bill.last_date[8..].parse().expect("validated bill date");
            ForecastEvent::new(
                bill.next_due_date,
                "monthly_bill",
                bill.name,
                bill.category,
                -bill.expected_amount,
            )
            .monthly(day, today, &end, &mut events);
        }
        for bill in self.lumpy_bills(today)? {
            if bill.next_due.as_str() > today && bill.next_due <= end {
                events.push(ForecastEvent::new(
                    bill.next_due,
                    "lumpy_bill",
                    bill.name,
                    bill.category,
                    -bill.last_amount,
                ));
            }
        }
        // Same-day deposits appear first. The watch uses the balance after all events that day.
        events.sort_by(|a, b| a.date.cmp(&b.date));

        let mut balance = starting_balance;
        let mut expected_inflows = Cents::ZERO;
        let mut expected_outflows = Cents::ZERO;
        let mut daily_points = Vec::with_capacity(days as usize);
        let mut scheduled = events.iter_mut().peekable();
        for offset in 1..=days {
            let date = date_from_days(today_day + i64::from(offset));
            let before = balance;
            while let Some(event) = scheduled.next_if(|event| event.date == date) {
                let amount = event.amount_cents;
                balance = add(balance, amount)?;
                event.running_balance = balance;
                if amount.is_negative() {
                    expected_outflows = add(expected_outflows, -amount)?;
                } else {
                    expected_inflows = add(expected_inflows, amount)?;
                }
            }
            let delta = balance.checked_sub(before).ok_or_else(amount_overflow)?;
            daily_points.push(ForecastDay {
                date,
                delta,
                balance,
            });
        }

        let lowest = daily_points
            .iter()
            .min_by_key(|p| p.balance)
            .expect("nonempty forecast");
        let below_cushion_days = daily_points.iter().filter(|p| p.balance < cushion).count() as u32;
        let first_below_cushion_date = daily_points
            .iter()
            .find(|p| p.balance < cushion)
            .map(|p| p.date.clone());
        let mut warnings = Vec::new();
        if let Some(first) = daily_points.iter().find(|p| p.balance.is_negative()) {
            warnings.push(format!("Projected cash falls below $0 on {}.", first.date));
        }
        if cushion > Cents::ZERO
            && let Some(first) = &first_below_cushion_date
        {
            let day_label = if below_cushion_days == 1 {
                "day"
            } else {
                "days"
            };
            warnings.push(format!(
                "Projected cash is below the ${cushion} safety cushion for {below_cushion_days} {day_label}, starting {first}."
            ));
        }
        if missing_balances > 0 {
            warnings.push("Some active liquid accounts have no recorded balance as of this forecast. Add balances on the Accounts page.".into());
        }
        if expected_inflows == Cents::ZERO {
            warnings.push(
                "No recurring income or planned income falls in this forecast window.".into(),
            );
        }
        if expected_outflows == Cents::ZERO {
            warnings.push("No recurring bills fall in this forecast window.".into());
        }

        Ok(CashForecast {
            as_of: today.to_owned(),
            horizon_days: days,
            cushion,
            starting_balance,
            ending_balance: balance,
            lowest_balance: lowest.balance,
            lowest_date: lowest.date.clone(),
            below_cushion_days,
            first_below_cushion_date,
            expected_inflows,
            expected_outflows,
            net_change: Cents(expected_inflows.0 - expected_outflows.0),
            daily_points,
            events,
            warnings,
        })
    }
}
