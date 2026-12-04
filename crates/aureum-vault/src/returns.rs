//! Investment value over time and time-weighted returns from the daily
//! balance snapshots. Money moved in or out counts as a flow when its
//! transaction has a transfer category; anything else is treated as return.

use crate::{Result, Vault};
use aureum_core::{
    Cents,
    ingest::AccountKind,
    returns::{Series, percent, time_weighted},
};
use rusqlite::{Connection, params};
use serde::Serialize;

pub(crate) const TRIMMED_FLOWS: &str = "returns_trimmed_through:";
pub(crate) const TRIM_BEFORE: &str = "history_trim_before";
pub(crate) const LEGACY_REVIEW: &str = "legacy_return_history";

pub(crate) fn latest_trimmed_flow(conn: &Connection) -> Result<Option<String>> {
    Ok(conn.query_row(
        "SELECT max(value) FROM meta WHERE key GLOB ?1",
        [format!("{TRIMMED_FLOWS}*")],
        |r| r.get(0),
    )?)
}

pub(crate) fn record_trim_cutoff(conn: &Connection, before: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO meta VALUES (?1, ?2)
                  ON CONFLICT (key) DO UPDATE SET value = max(meta.value, excluded.value)",
        params![TRIM_BEFORE, before],
    )?;
    Ok(())
}

pub(crate) fn set_legacy_return_floor(conn: &Connection, through: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO meta (key, value) SELECT ?2 || id, ?1 FROM accounts WHERE true
         ON CONFLICT (key) DO UPDATE SET value = max(meta.value, excluded.value)",
        params![through, TRIMMED_FLOWS],
    )?;
    Ok(())
}

pub(crate) fn inherit_trim_on_reclassification(conn: &Connection, id: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO meta (key, value)
         SELECT ?1, date(value, '-1 day') FROM meta
         WHERE key = ?2 AND NOT EXISTS (SELECT 1 FROM meta WHERE key = ?3)
         ON CONFLICT (key) DO UPDATE SET value = max(meta.value, excluded.value)",
        params![format!("{TRIMMED_FLOWS}{id}"), TRIM_BEFORE, LEGACY_REVIEW],
    )?;
    Ok(())
}

pub(crate) fn apply_legacy_cutoff(conn: &Connection, before: &str) -> Result<()> {
    crate::check_date(before)?;
    if latest_trimmed_flow(conn)?
        .as_deref()
        .is_some_and(|date| date >= before)
    {
        return crate::invalid(
            "Investment history was removed on or after that date. Enter the first date kept by the most recent trim.",
        );
    }
    let through: String = conn.query_row("SELECT date(?1, '-1 day')", [before], |r| r.get(0))?;
    set_legacy_return_floor(conn, &through)?;
    record_trim_cutoff(conn, before)
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Returns {
    /// Percent with two decimals; `None` until there is that much history.
    pub one_month: Option<String>,
    pub three_months: Option<String>,
    pub since_start: Option<String>,
    pub start: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct AccountReturns {
    pub account_id: i64,
    pub name: String,
    pub tax_treatment: String,
    pub value: Option<Cents>,
    pub returns: Returns,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ValuePoint {
    pub date: String,
    pub value: Cents,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PerformanceReport {
    pub household: Returns,
    pub accounts: Vec<AccountReturns>,
    /// Household investment value on each snapshot date.
    pub history: Vec<ValuePoint>,
    /// Transactions in investment accounts with no category, which may hide
    /// a contribution or withdrawal.
    pub uncategorized: i64,
    /// Earlier vaults did not always record that investment cash flows had been trimmed.
    pub legacy_trim_warning: Option<String>,
}

/// `date` moved back by `months`, clamped to the end of a shorter month.
fn months_before(date: &str, months: i32) -> Option<String> {
    let (y, rest) = date.split_once('-')?;
    let (m, d) = rest.split_once('-')?;
    let (y, m, d): (i32, i32, u32) = (y.parse().ok()?, m.parse().ok()?, d.parse().ok()?);
    let total = y * 12 + (m - 1) - months;
    let (y, m) = (total.div_euclid(12), total.rem_euclid(12) + 1);
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let last = match m {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    Some(format!("{y:04}-{m:02}-{:02}", d.min(last)))
}

fn returns(series: &[&Series]) -> Returns {
    let first = series
        .iter()
        .filter_map(|s| s.values.keys().next())
        .min()
        .cloned();
    let last = series
        .iter()
        .filter_map(|s| s.values.keys().next_back())
        .max()
        .cloned();
    let (Some(first), Some(last)) = (first, last) else {
        return Returns {
            one_month: None,
            three_months: None,
            since_start: None,
            start: None,
        };
    };
    // A window needs a snapshot on or before its start.
    let window = |months| {
        let start = months_before(&last, months)?;
        (first <= start)
            .then(|| time_weighted(series, &start, &last))
            .flatten()
            .map(percent)
    };
    Returns {
        one_month: window(1),
        three_months: window(3),
        since_start: time_weighted(series, &first, &last).map(percent),
        start: Some(first),
    }
}

impl Vault {
    /// Supply the first retained date, or confirm that the complete flows are present.
    /// This changes return baselines only. All dated valuations and transactions are kept.
    pub fn confirm_legacy_return_history(&mut self, first_retained: Option<&str>) -> Result<()> {
        if !self.meta_exists(LEGACY_REVIEW)? {
            return crate::invalid("There is no legacy investment history awaiting confirmation.");
        }
        let tx = self.tx()?;
        if let Some(before) = first_retained {
            apply_legacy_cutoff(&tx, before)?;
        } else {
            tx.execute(
                "DELETE FROM meta WHERE key GLOB ?1 OR key = ?2",
                params![format!("{TRIMMED_FLOWS}*"), TRIM_BEFORE],
            )?;
        }
        tx.execute("DELETE FROM meta WHERE key = ?1", [LEGACY_REVIEW])?;
        tx.commit()?;
        Ok(())
    }

    /// Each open investment account's balance snapshots and transfer flows.
    #[allow(clippy::type_complexity)]
    fn investment_series(&self) -> Result<Vec<(i64, String, String, Series)>> {
        let accounts: Vec<(i64, String, String, String)> = self
            .conn
            .prepare(
                "SELECT id, name, kind, tax_treatment FROM accounts WHERE archived = 0 ORDER BY name",
            )?
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter(|(_, _, kind, _)| AccountKind::parse(kind).is_some_and(AccountKind::is_investment))
            .collect();
        let mut values = self.conn.prepare(
            "SELECT as_of, balance_cents FROM balances
             WHERE account_id = ?1 AND source NOT IN ('history', 'opening')
             ORDER BY as_of",
        )?;
        let mut flows = self.conn.prepare(
            "SELECT date, sum(amount_cents) FROM posted_transfers WHERE account_id = ?1 GROUP BY date",
        )?;
        let mut all = Vec::new();
        for (id, name, _, tax) in &accounts {
            let series = Series {
                values: values
                    .query_map([id], |r| Ok((r.get::<_, String>(0)?, Cents(r.get(1)?))))?
                    .collect::<rusqlite::Result<_>>()?,
                flows: flows
                    .query_map([id], |r| Ok((r.get::<_, String>(0)?, Cents(r.get(1)?))))?
                    .collect::<rusqlite::Result<_>>()?,
            };
            all.push((*id, name.clone(), tax.clone(), series));
        }
        Ok(all)
    }

    fn retain_return_values(
        &self,
        account_id: i64,
        series: &mut Series,
        unconfirmed_trim: bool,
    ) -> Result<()> {
        if let Some(through) = self.meta_get(&format!("{TRIMMED_FLOWS}{account_id}"))? {
            // The old trim kept one pre-cutoff balance per account. If even the
            // oldest value follows the last *known* removed flow, it can still
            // precede a removed split. Wait for the cutoff before using it.
            if unconfirmed_trim && series.values.keys().next().is_some_and(|d| d >= &through) {
                series.values.clear();
                return Ok(());
            }
            // A value on the transfer date already includes that day's flows.
            series.values.retain(|date, _| date >= &through);
        }
        Ok(())
    }

    /// The household's time-weighted investment return, in percent, from
    /// the last snapshot in `opening` (first, last date) to the last in
    /// `closing`, with the closing date and the uncategorized investment
    /// transactions between, which may hide a contribution or withdrawal;
    /// none unless both have a snapshot.
    pub(crate) fn household_return(
        &self,
        opening: (&str, &str),
        closing: (&str, &str),
    ) -> Result<Option<(f64, String, i64)>> {
        // This report has no place to present a provisional return.
        if self.meta_exists(LEGACY_REVIEW)? {
            return Ok(None);
        }
        let mut all = self.investment_series()?;
        for (id, _, _, series) in &mut all {
            self.retain_return_values(*id, series, false)?;
        }
        let refs: Vec<&Series> = all.iter().map(|(_, _, _, s)| s).collect();
        let last_in = |(first, last): (&str, &str)| {
            refs.iter()
                .filter_map(|s| s.values.range(..=last.to_owned()).next_back())
                .map(|(d, _)| d.clone())
                .max()
                .filter(|d| d.as_str() >= first)
        };
        let (Some(from), Some(to)) = (last_in(opening), last_in(closing)) else {
            return Ok(None);
        };
        let mut uncategorized = 0;
        let mut count = self.conn.prepare(
            "SELECT count(DISTINCT l.transaction_id) FROM bank_ledger l
             JOIN transactions t ON t.id = l.transaction_id
             WHERE l.category_id IS NULL AND l.account_id = ?1 AND t.date > ?2 AND t.date <= ?3",
        )?;
        for (id, ..) in &all {
            uncategorized += count.query_row(params![id, from, to], |r| r.get::<_, i64>(0))?;
        }
        Ok(time_weighted(&refs, &from, &to)
            .and_then(|f| percent(f).parse().ok())
            .map(|p| (p, to, uncategorized)))
    }

    pub fn performance(&self) -> Result<PerformanceReport> {
        let legacy = self.meta_get(LEGACY_REVIEW)?;
        let mut all = self.investment_series()?;
        let accounts: Vec<i64> = all.iter().map(|a| a.0).collect();
        let refs: Vec<&Series> = all.iter().map(|(_, _, _, s)| s).collect();
        let mut dates: Vec<&String> = refs.iter().flat_map(|s| s.values.keys()).collect();
        dates.sort_unstable();
        dates.dedup();
        let history = dates
            .into_iter()
            .map(|d| ValuePoint {
                date: d.clone(),
                value: refs
                    .iter()
                    .filter_map(|s| s.values.range::<String, _>(..=d.clone()).next_back())
                    .map(|(_, v)| *v)
                    .sum(),
            })
            .collect();
        let uncategorized = if accounts.is_empty() {
            0
        } else {
            let ids: Vec<String> = accounts.iter().map(|a| a.to_string()).collect();
            self.conn.query_row(
                &format!(
                    "SELECT count(DISTINCT transaction_id) FROM bank_ledger WHERE category_id IS NULL AND account_id IN ({})",
                    ids.join(",")
                ),
                params![],
                |r| r.get(0),
            )?
        };
        let accounts = all
            .iter_mut()
            .map(|(id, name, tax, series)| {
                let value = series.values.values().next_back().copied();
                if legacy.as_deref() == Some("opening") {
                    series.values.clear();
                } else {
                    self.retain_return_values(*id, series, legacy.as_deref() == Some("trimmed"))?;
                }
                Ok(AccountReturns {
                    account_id: *id,
                    name: name.clone(),
                    tax_treatment: tax.clone(),
                    value,
                    returns: returns(&[series]),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let refs: Vec<&Series> = all.iter().map(|(_, _, _, s)| s).collect();
        Ok(PerformanceReport {
            household: returns(&refs),
            accounts,
            history,
            uncategorized,
            legacy_trim_warning: legacy.map(|state| {
                if state == "opening" {
                    "Investment returns are waiting for the most recent trim cutoff or confirmation that the missing transfers were restored."
                } else {
                    "These returns assume the investment transfers are complete. If history was trimmed, enter the first date kept or restore the missing transfers. Otherwise confirm the history is complete."
                }.into()
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn months_back_clamp_to_short_months() {
        assert_eq!(
            super::months_before("2026-03-31", 1).as_deref(),
            Some("2026-02-28")
        );
        assert_eq!(
            super::months_before("2026-01-15", 3).as_deref(),
            Some("2025-10-15")
        );
    }
}
