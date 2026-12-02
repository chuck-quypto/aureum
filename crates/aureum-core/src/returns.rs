//! Time-weighted return from dated account values and the money moved in
//! or out between them, as Aureum's daily snapshots record them.

use crate::Cents;
use std::collections::BTreeMap;
use std::ops::Bound::{Excluded, Included, Unbounded};

const SCALE: i128 = 1_000_000_000_000;

/// One account's values by date and its external flows by date (positive
/// when money came in). A flow on a snapshot date is taken to have arrived
/// before that day's value was read.
#[derive(Clone, Debug, Default)]
pub struct Series {
    pub values: BTreeMap<String, Cents>,
    pub flows: BTreeMap<String, Cents>,
}

impl Series {
    /// An inferred balance spent down to zero needs a fresh snapshot.
    fn value_on(&self, date: &str) -> Result<Option<i128>, ()> {
        let Some((snapshot, value)) = self
            .values
            .range::<str, _>((Unbounded, Included(date)))
            .next_back()
        else {
            return Ok(None);
        };
        let mut balance = i128::from(value.0);
        for flow in self.flows_between(snapshot, date) {
            let remaining = balance + flow;
            if balance > 0 && remaining <= 0 {
                return Err(());
            }
            balance = remaining;
        }
        Ok(Some(balance))
    }

    fn flows_between(&self, after: &str, through: &str) -> impl Iterator<Item = i128> {
        self.flows
            .range::<str, _>((Excluded(after), Included(through)))
            .map(|(_, f)| i128::from(f.0))
    }
}

/// The growth factor, scaled by 10^12, of `series` taken together from
/// `start` to `end`. Each step between snapshot dates counts the accounts
/// valued at both ends, so an account that appears later joins without
/// looking like a gain. Known flows roll stale snapshots forward, including
/// to the start of the window, and net across accounts on the day they occur.
/// A stale balance exhausted by withdrawals delays the step until a fresh
/// snapshot. Returns `None` when either endpoint is unresolved or no step
/// has a positive opening value.
pub fn time_weighted(series: &[&Series], start: &str, end: &str) -> Option<i128> {
    let mut dates: Vec<&str> = series
        .iter()
        .flat_map(|s| s.values.keys().map(String::as_str))
        .filter(|d| *d >= start && *d <= end)
        .collect();
    if series
        .iter()
        .any(|s| s.values.keys().next().is_some_and(|d| d.as_str() < start))
    {
        dates.push(start);
    }
    dates.sort_unstable();
    dates.dedup();
    let first = *dates.first()?;
    let last = *dates.last()?;
    let mut observations = dates.into_iter().filter_map(|date| {
        let values = series
            .iter()
            .map(|s| s.value_on(date))
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        Some((date, values))
    });
    let (mut from, mut opening_values) = observations.next()?;
    if from != first {
        return None;
    }
    let mut factor = None;
    for (to, closing_values) in observations {
        let (mut opening, mut closing, mut flows) = (0i128, 0i128, 0i128);
        for ((s, a), b) in series.iter().zip(&opening_values).zip(&closing_values) {
            let (Some(a), Some(b)) = (a, b) else {
                continue;
            };
            opening += a;
            closing += b;
            flows += s.flows_between(from, to).sum::<i128>();
        }
        if opening > 0 {
            let step = (closing - flows) * SCALE / opening;
            factor = Some(factor.unwrap_or(SCALE) * step / SCALE);
        }
        from = to;
        opening_values = closing_values;
    }
    factor.filter(|_| from == last)
}

/// A factor as a percent change with two decimals, e.g. `"-1.25"`.
pub fn percent(factor: i128) -> String {
    let bp = factor - SCALE;
    // Hundredths of a percent, rounded half away from zero.
    let unit = SCALE / 10_000;
    let hundredths = (bp.abs() * 2 + unit) / (2 * unit);
    let sign = if bp < 0 && hundredths > 0 { "-" } else { "" };
    format!("{sign}{}.{:02}", hundredths / 100, hundredths % 100)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::rng;

    fn series(values: &[(&str, i64)], flows: &[(&str, i64)]) -> Series {
        Series {
            values: values
                .iter()
                .map(|(d, v)| ((*d).into(), Cents(*v)))
                .collect(),
            flows: flows
                .iter()
                .map(|(d, v)| ((*d).into(), Cents(*v)))
                .collect(),
        }
    }

    #[test]
    fn contributions_are_not_returns() {
        // 100 grows 10% to 110, then 50 is added and the whole grows 10%.
        let s = series(
            &[
                ("2026-01-01", 10_000),
                ("2026-02-01", 11_000),
                ("2026-03-01", 17_600),
            ],
            &[("2026-02-15", 5_000)],
        );
        // Second step: (17600 - 5000) / 11000 = 14.545%, so about 26.0% in all.
        let f = time_weighted(&[&s], "2026-01-01", "2026-03-01").unwrap();
        assert_eq!(percent(f), "26.00");
        let f = time_weighted(&[&s], "2026-01-01", "2026-02-01").unwrap();
        assert_eq!(percent(f), "10.00");
        assert_eq!(time_weighted(&[&s], "2026-03-01", "2026-03-01"), None);
    }

    #[test]
    fn staggered_snapshots_account_for_flows() {
        let a = series(
            &[("2026-01-01", 10_000), ("2026-01-03", 15_000)],
            &[("2026-01-02", 5_000)],
        );
        let b = series(&[("2026-01-01", 10_000), ("2026-01-02", 12_000)], &[]);

        let before_a_updates = time_weighted(&[&a, &b], "2026-01-01", "2026-01-02");
        let after_a_updates = time_weighted(&[&a, &b], "2026-01-01", "2026-01-03");
        // B earns 2,000 on a household opening balance of 20,000.
        assert_eq!(before_a_updates.map(percent).as_deref(), Some("10.00"));
        assert_eq!(after_a_updates.map(percent).as_deref(), Some("10.00"));

        let a = series(
            &[("2026-01-01", 10_000), ("2026-01-02", 1_000)],
            &[("2026-01-02", -9_000)],
        );
        let b = series(
            &[("2026-01-01", 10_000), ("2026-01-03", 20_000)],
            &[("2026-01-02", 9_000)],
        );

        let after_transfer = time_weighted(&[&a, &b], "2026-01-01", "2026-01-02");
        let after_gain = time_weighted(&[&a, &b], "2026-01-01", "2026-01-03");
        assert_eq!(after_transfer.map(percent).as_deref(), Some("0.00"));
        assert_eq!(after_gain.map(percent).as_deref(), Some("5.00"));
    }

    #[test]
    fn stale_account_full_withdrawal_is_reconciled_at_its_next_snapshot() {
        let a = series(
            &[("2026-01-01", 10_000), ("2026-01-04", 0)],
            &[("2026-01-03", -11_000)],
        );
        let b = series(&[("2026-01-01", 1_000), ("2026-01-03", 1_000)], &[]);
        let after_withdrawal = time_weighted(&[&a, &b], "2026-01-01", "2026-01-04");
        assert_eq!(after_withdrawal.map(percent).as_deref(), Some("9.09"));

        // B's earlier loss needs to stay linked to the corrected household return.
        let mut b = b;
        b.values.insert("2026-01-02".into(), Cents(800));
        let before_withdrawal = time_weighted(&[&a, &b], "2026-01-01", "2026-01-02");
        assert_eq!(before_withdrawal.map(percent).as_deref(), Some("-1.82"));
        assert_eq!(time_weighted(&[&a, &b], "2026-01-01", "2026-01-03"), None);
        let reconciled = time_weighted(&[&a, &b], "2026-01-01", "2026-01-04");
        assert_eq!(reconciled.map(percent).as_deref(), Some("9.09"));

        b.values.insert("2026-01-05".into(), Cents(1_000));
        assert_eq!(time_weighted(&[&a, &b], "2026-01-03", "2026-01-05"), None);
    }

    #[test]
    fn a_late_account_joins_without_a_jump() {
        let a = series(
            &[
                ("2026-01-01", 10_000),
                ("2026-01-02", 10_100),
                ("2026-01-03", 10_100),
            ],
            &[],
        );
        let b = series(&[("2026-01-02", 50_000), ("2026-01-03", 50_000)], &[]);
        let f = time_weighted(&[&a, &b], "2026-01-01", "2026-01-03").unwrap();
        assert_eq!(percent(f), "1.00");
        assert_eq!(percent(SCALE * 98 / 100), "-2.00");
    }

    #[test]
    fn household_return_tracks_market_gain_through_transfers_and_boundary_flows() {
        let (start, middle, end) = ("2026-01-01", "2026-01-03", "2026-01-05");
        for seed in 1..=128 {
            let mut draw = rng(seed);
            let equity = 100_000 + draw(900_000);
            let cash = 100_000 + draw(900_000);
            let transfer = 1 + draw(50_000);
            let deposit = 1 + draw(20_000);
            let withdrawal = 1 + draw(20_000);
            let gain = draw(20_001) - 10_000;
            let stock_mid = equity + transfer;
            let cash_mid = cash - transfer + deposit;
            let stock = series(
                &[
                    (start, equity),
                    (middle, stock_mid),
                    (end, stock_mid + gain),
                ],
                &[(middle, transfer)],
            );
            let bank = series(
                &[
                    (start, cash),
                    (middle, cash_mid),
                    (end, cash_mid - withdrawal),
                ],
                &[
                    (start, cash),
                    ("2026-01-02", deposit),
                    (middle, -transfer),
                    (end, -withdrawal),
                ],
            );
            let household = [&stock, &bank];
            assert_eq!(
                time_weighted(&household, start, middle),
                Some(SCALE),
                "seed {seed}"
            );
            let invested = i128::from(stock_mid + cash_mid);
            let expected = (invested + i128::from(gain)) * SCALE / invested;
            assert_eq!(
                time_weighted(&household, start, end),
                Some(expected),
                "seed {seed}"
            );
        }
    }

    #[test]
    fn an_opening_date_between_snapshots_includes_stale_values_and_flows() {
        let (start, middle, end) = ("2026-02-01", "2026-02-14", "2026-03-01");
        let equity = series(
            &[("2026-01-20", 13_000), (middle, 11_000), (end, 11_000)],
            &[
                ("2026-01-27", -2_000),
                (start, 1_000),
                ("2026-02-10", -2_000),
            ],
        );
        let margin = series(
            &[("2026-01-20", -4_000), (middle, 0)],
            &[("2026-01-27", 2_000), ("2026-02-10", 2_000)],
        );

        // The opening $100 already includes the deposit. Paying off margin
        // moves money within the household. Equity's $10 gain is the only return.
        for household in [[&equity, &margin], [&margin, &equity]] {
            assert_eq!(
                time_weighted(&household, start, end),
                Some(1_100_000_000_000)
            );
        }
        assert_eq!(time_weighted(&[&margin], start, end), None);
    }

    #[test]
    fn zero_opening_and_total_loss_have_distinct_returns() {
        let dates = ["2026-01-01", "2026-01-02", "2026-01-03"];
        let s = series(
            &[(dates[0], 0), (dates[1], 100), (dates[2], 0)],
            &[(dates[1], 100)],
        );
        assert_eq!(time_weighted(&[&s], dates[0], dates[1]), None);
        assert_eq!(time_weighted(&[&s], dates[0], dates[2]), Some(0));
        assert_eq!(percent(0), "-100.00");
    }
}
