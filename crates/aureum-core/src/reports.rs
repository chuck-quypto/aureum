use crate::{
    MoneyInput, MoneyOutput,
    accounts::{Account, Nature, Observation, validate_date},
    imports::Interval,
    money_from_cents, roundtrip_usd,
};
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, PartialEq, Serialize)]
pub struct Snapshot {
    pub as_of: String,
    pub assets: MoneyOutput,
    pub liabilities: MoneyOutput,
    pub net_worth: MoneyOutput,
    pub missing_accounts: usize,
}

pub struct Activity<'a> {
    pub id: &'a str,
    pub account_id: &'a str,
    pub as_of: Option<&'a str>,
    pub cents: &'a str,
    pub pending: bool,
}
pub struct Coverage<'a> {
    pub account_id: &'a str,
    pub start: &'a str,
    pub end: &'a str,
    pub receipt_id: &'a str,
}
#[derive(Debug, PartialEq, Serialize)]
pub struct Comparison {
    pub account_id: String,
    pub opening_id: Option<String>,
    pub closing_id: Option<String>,
    pub period: Option<Interval>,
    pub known_activity: MoneyOutput,
    pub expected: Option<MoneyOutput>,
    pub difference: Option<MoneyOutput>,
    pub reason: Option<&'static str>,
    pub activity_ids: Vec<String>,
    pub excluded_activity_ids: Vec<String>,
    pub receipt_ids: Vec<String>,
}
#[derive(Debug, PartialEq, Serialize)]
pub struct Report {
    pub history: Vec<Snapshot>,
    pub reconciliation: Vec<Comparison>,
    pub coverage: Vec<crate::budgets::Coverage>,
}

fn cents(value: &MoneyOutput) -> Result<i128, &'static str> {
    let verified = roundtrip_usd(MoneyInput {
        currency: value.currency.into(),
        amount: value.amount.clone(),
    })?;
    if verified.cents != value.cents {
        return Err("INVALID_REPORT_VALUE");
    }
    value
        .cents
        .parse::<i64>()
        .map(i128::from)
        .map_err(|_| "INVALID_REPORT_VALUE")
}

fn validate_accounts(accounts: &[Account]) -> Result<(), &'static str> {
    if accounts.len() > 1000 || accounts.iter().map(|a| a.observations.len()).sum::<usize>() > 10000
    {
        return Err("REPORT_OVER_LIMIT");
    }
    let mut ids = HashSet::new();
    for account in accounts {
        if !ids.insert(&account.id) {
            return Err("DUPLICATE_ACCOUNT");
        }
        for observation in &account.observations {
            validate_date(observation.as_of.as_deref())?;
            cents(&observation.value)?;
        }
    }
    Ok(())
}

pub fn history(accounts: &[Account]) -> Result<Vec<Snapshot>, &'static str> {
    validate_accounts(accounts)?;
    let mut events: BTreeMap<&str, Vec<(usize, &Observation)>> = BTreeMap::new();
    for (index, account) in accounts.iter().enumerate() {
        for observation in &account.observations {
            if !observation.superseded
                && let Some(date) = observation.as_of.as_deref()
            {
                events.entry(date).or_default().push((index, observation));
            }
        }
    }
    let mut selected = vec![None; accounts.len()];
    let (mut assets, mut liabilities, mut valued) = (0i128, 0i128, 0usize);
    let mut history = Vec::new();
    for (date, updates) in events {
        for (index, observation) in updates {
            if let Some(previous) = selected[index] {
                if previous >= 0 {
                    assets = assets.checked_sub(previous).ok_or("REPORT_OUT_OF_RANGE")?;
                } else {
                    liabilities = liabilities
                        .checked_sub(previous)
                        .ok_or("REPORT_OUT_OF_RANGE")?;
                }
            } else {
                valued += 1;
            }
            let value = cents(&observation.value)?;
            if value >= 0 {
                assets = assets.checked_add(value).ok_or("REPORT_OUT_OF_RANGE")?;
            } else {
                liabilities = liabilities
                    .checked_add(value)
                    .ok_or("REPORT_OUT_OF_RANGE")?;
            }
            selected[index] = Some(value);
        }
        history.push(Snapshot {
            as_of: date.into(),
            assets: money_from_cents(assets),
            liabilities: money_from_cents(liabilities),
            net_worth: money_from_cents(
                assets
                    .checked_add(liabilities)
                    .ok_or("REPORT_OUT_OF_RANGE")?,
            ),
            missing_accounts: accounts.len() - valued,
        });
    }
    Ok(history)
}

pub(crate) fn ordinal(date: &str) -> Result<i32, &'static str> {
    validate_date(Some(date))?;
    let year = date[..4]
        .parse::<i32>()
        .map_err(|_| "INVALID_OBSERVATION_DATE")?;
    let month = date[5..7]
        .parse::<usize>()
        .map_err(|_| "INVALID_OBSERVATION_DATE")?;
    let day = date[8..]
        .parse::<i32>()
        .map_err(|_| "INVALID_OBSERVATION_DATE")?;
    let years = year - 1;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    Ok(years * 365 + years / 4 - years / 100
        + years / 400
        + [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334][month - 1]
        + day
        + i32::from(leap && month > 2))
}

pub(crate) fn date_from_unix_days(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

pub fn reconcile(
    accounts: &[Account],
    activity: &[Activity<'_>],
    coverage: &[Coverage<'_>],
) -> Result<Vec<Comparison>, &'static str> {
    validate_accounts(accounts)?;
    if activity.len() > 1000 || coverage.len() > 2000 {
        return Err("REPORT_OVER_LIMIT");
    }
    let mut ids = HashSet::new();
    for row in activity {
        if !accounts.iter().any(|a| a.id == row.account_id) || !ids.insert((row.account_id, row.id))
        {
            return Err("INVALID_REPORT_ACTIVITY");
        }
        validate_date(row.as_of)?;
        row.cents
            .parse::<i64>()
            .map_err(|_| "INVALID_REPORT_VALUE")?;
    }
    for scope in coverage {
        if !accounts.iter().any(|a| a.id == scope.account_id)
            || ordinal(scope.start)? > ordinal(scope.end)?
        {
            return Err("INVALID_REPORT_COVERAGE");
        }
    }
    let mut result = Vec::new();
    for account in accounts {
        let mut dated = BTreeMap::new();
        for observation in &account.observations {
            if !observation.superseded
                && let Some(date) = observation.as_of.as_deref()
            {
                dated.insert(date, observation);
            }
        }
        let mut endpoints = dated.into_iter().rev();
        let closing = endpoints.next();
        let opening = endpoints.next();
        let mut comparison = Comparison {
            account_id: account.id.clone(),
            opening_id: opening.map(|(_, o)| o.id.clone()),
            closing_id: closing.map(|(_, o)| o.id.clone()),
            period: None,
            known_activity: money_from_cents(0),
            expected: None,
            difference: None,
            reason: Some("MISSING_DATED_BALANCES"),
            activity_ids: Vec::new(),
            excluded_activity_ids: Vec::new(),
            receipt_ids: Vec::new(),
        };
        if let (Some((start, open)), Some((end, close))) = (opening, closing) {
            comparison.period = Some(Interval {
                start: start.into(),
                end: end.into(),
            });
            let mut total = 0i128;
            for row in activity.iter().filter(|r| r.account_id == account.id) {
                match row.as_of {
                    None => comparison.excluded_activity_ids.push(row.id.into()),
                    Some(date) if date > start && date <= end => {
                        if row.pending {
                            comparison.excluded_activity_ids.push(row.id.into());
                        } else {
                            total = total
                                .checked_add(
                                    row.cents
                                        .parse::<i64>()
                                        .map_err(|_| "INVALID_REPORT_VALUE")?
                                        as i128,
                                )
                                .ok_or("REPORT_OUT_OF_RANGE")?;
                            comparison.activity_ids.push(row.id.into());
                        }
                    }
                    _ => (),
                }
            }
            comparison.known_activity = money_from_cents(total);
            let mut intervals = Vec::new();
            for scope in coverage
                .iter()
                .filter(|c| c.account_id == account.id && c.end > start && c.start <= end)
            {
                intervals.push((ordinal(scope.start)?, ordinal(scope.end)?));
                if !comparison
                    .receipt_ids
                    .iter()
                    .any(|id| id == scope.receipt_id)
                {
                    comparison.receipt_ids.push(scope.receipt_id.into());
                }
            }
            intervals.sort();
            let mut cursor = ordinal(start)? + 1;
            for (first, last) in intervals {
                if first > cursor {
                    break;
                }
                cursor = cursor.max(last + 1);
            }
            comparison.reason = if !matches!(account.nature, Nature::Cash | Nature::Credit) {
                Some("VALUATION_ACTIVITY_UNQUALIFIED")
            } else if !comparison.excluded_activity_ids.is_empty() {
                Some("UNDATED_OR_PENDING_ACTIVITY")
            } else if cursor <= ordinal(end)? {
                Some("INCOMPLETE_ACTIVITY_COVERAGE")
            } else {
                None
            };
            if comparison.reason.is_none() {
                let expected = cents(&open.value)?
                    .checked_add(total)
                    .ok_or("REPORT_OUT_OF_RANGE")?;
                comparison.expected = Some(money_from_cents(expected));
                comparison.difference = Some(money_from_cents(
                    cents(&close.value)?
                        .checked_sub(expected)
                        .ok_or("REPORT_OUT_OF_RANGE")?,
                ));
            }
        }
        result.push(comparison);
    }
    Ok(result)
}
