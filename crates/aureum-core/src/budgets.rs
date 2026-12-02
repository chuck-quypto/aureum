use crate::{
    MoneyInput, MoneyOutput,
    accounts::validate_date,
    imports::identifier,
    money_from_cents,
    movements::{self, AccountScope, MovementReview},
    reports::ordinal,
    roundtrip_usd,
    splits::{self, SplitSet},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeriodAllocation {
    pub month: String,
    pub category_id: String,
    pub amount: String,
    pub policy: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Coverage {
    pub account_id: String,
    pub start: String,
    pub end: String,
    pub receipt_id: String,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Activity {
    pub record_id: String,
    pub source_key: [String; 3],
    pub account_id: String,
    pub amount: String,
    pub active: bool,
    pub posted: bool,
    pub posted_date: Option<String>,
    pub effective_date: Option<String>,
    pub category_id: Option<String>,
    pub category_review_required: bool,
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Context {
    pub month: String,
    pub accounts: Vec<AccountScope>,
    pub categories: Vec<String>,
    pub activities: Vec<Activity>,
    pub splits: Vec<SplitSet>,
    pub movements: Vec<MovementReview>,
    pub allocations: Vec<PeriodAllocation>,
    pub coverage: Vec<Coverage>,
    #[serde(default)]
    pub investment_links: Vec<movements::InvestmentCashLink>,
}
#[derive(Serialize)]
pub struct Envelope {
    pub category_id: Option<String>,
    pub assigned: MoneyOutput,
    pub actual: MoneyOutput,
    pub remaining: MoneyOutput,
}
#[derive(Serialize)]
pub struct Line {
    pub record_id: String,
    pub set_id: Option<String>,
    pub allocation_id: Option<String>,
    pub category_id: Option<String>,
    pub date: String,
    pub effective_date_fallback: bool,
    pub income: bool,
    pub value: MoneyOutput,
}
#[derive(Serialize)]
pub struct Report {
    pub month: String,
    pub policy: &'static str,
    pub available: bool,
    pub coverage_missing: Vec<String>,
    pub held_record_ids: Vec<String>,
    pub undated_record_ids: Vec<String>,
    pub pending_record_ids: Vec<String>,
    pub income: MoneyOutput,
    pub assigned: MoneyOutput,
    pub actual: MoneyOutput,
    pub remaining: MoneyOutput,
    pub unassigned_income: MoneyOutput,
    pub after_spending: MoneyOutput,
    pub envelopes: Vec<Envelope>,
    pub lines: Vec<Line>,
    pub receipt_ids: Vec<String>,
}

pub fn period(month: &str) -> Result<(String, String), &'static str> {
    if month.len() != 7 || !month.is_ascii() || month.as_bytes()[4] != b'-' {
        return Err("INVALID_BUDGET_MONTH");
    }
    let start = format!("{month}-01");
    validate_date(Some(&start))?;
    let year = month[..4]
        .parse::<u32>()
        .map_err(|_| "INVALID_BUDGET_MONTH")?;
    let m = month[5..]
        .parse::<usize>()
        .map_err(|_| "INVALID_BUDGET_MONTH")?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = [
        31,
        28 + u32::from(leap),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ][m - 1];
    Ok((start, format!("{month}-{days:02}")))
}
fn cents(amount: &str) -> Result<i128, &'static str> {
    roundtrip_usd(MoneyInput {
        currency: "USD".into(),
        amount: amount.into(),
    })?
    .cents
    .parse()
    .map_err(|_| "INVALID_BUDGET_AMOUNT")
}
pub fn validate_allocations(
    rows: &[PeriodAllocation],
    categories: &[String],
) -> Result<(), &'static str> {
    if rows.len() > 1000 || categories.len() > 1000 {
        return Err("BUDGET_LIMIT");
    }
    let mut ids = HashSet::new();
    for id in categories {
        if !identifier(id) || !ids.insert(id) {
            return Err("INVALID_BUDGET_CATEGORY");
        }
    }
    let mut keys = HashSet::new();
    for row in rows {
        period(&row.month)?;
        if !ids.contains(&row.category_id)
            || row.policy != "no_rollover"
            || cents(&row.amount)? < 0
            || !keys.insert((&row.month, &row.category_id))
        {
            return Err("INVALID_PERIOD_ALLOCATION");
        }
    }
    Ok(())
}
pub fn calculate(context: Context) -> Result<Report, &'static str> {
    let (start, end) = period(&context.month)?;
    calculate_interval(context, &start, &end)
}
pub fn calculate_interval(
    context: Context,
    start: &str,
    end: &str,
) -> Result<Report, &'static str> {
    period(&context.month)?;
    validate_date(Some(start))?;
    validate_date(Some(end))?;
    let length = ordinal(end)? - ordinal(start)?;
    if !(0..366).contains(&length) {
        return Err("INVALID_BUDGET_INTERVAL");
    }
    let start = start.to_owned();
    let end = end.to_owned();
    validate_allocations(&context.allocations, &context.categories)?;
    if context.coverage.len() > 2000
        || context.activities.len() > 1000
        || context.accounts.len() > 1000
    {
        return Err("BUDGET_LIMIT");
    }
    let accounts = context
        .accounts
        .iter()
        .map(|a| a.id.clone())
        .collect::<Vec<_>>();
    let mut records = HashMap::new();
    for row in &context.activities {
        validate_date(row.posted_date.as_deref())?;
        validate_date(row.effective_date.as_deref())?;
        if row
            .category_id
            .as_ref()
            .is_some_and(|id| !context.categories.contains(id))
            || records.insert(row.record_id.as_str(), row).is_some()
        {
            return Err("INVALID_BUDGET_ACTIVITY");
        }
    }
    let cash = movements::evaluate(
        movements::Context {
            accounts: context.accounts,
            activities: context
                .activities
                .iter()
                .map(|r| movements::Activity {
                    record_id: r.record_id.clone(),
                    source_key: r.source_key.clone(),
                    account_id: r.account_id.clone(),
                    amount: r.amount.clone(),
                    active: r.active,
                    posted: r.posted,
                })
                .collect(),
            reviews: context.movements,
            scope: None,
            investment_links: context.investment_links,
        },
        None,
    )?
    .report;
    let split = splits::project(
        context
            .activities
            .iter()
            .map(|r| splits::Activity {
                record_id: r.record_id.clone(),
                source_key: r.source_key.clone(),
                active: r.active,
                posted: r.posted,
                category_id: r.category_id.clone(),
                amount: r.amount.clone(),
            })
            .collect(),
        context.splits,
    )?;
    if split.lines.iter().any(|l| {
        l.category_id
            .as_ref()
            .is_some_and(|id| !context.categories.contains(id))
    }) {
        return Err("INVALID_BUDGET_CATEGORY");
    }
    let treatments = cash
        .lines
        .iter()
        .map(|l| (l.record_id.as_str(), l.treatment))
        .collect::<HashMap<_, _>>();
    let mut coverage_missing = Vec::new();
    let mut receipt_ids = Vec::new();
    for coverage in &context.coverage {
        if !accounts.contains(&coverage.account_id)
            || !identifier(&coverage.receipt_id)
            || ordinal(&coverage.start)? > ordinal(&coverage.end)?
        {
            return Err("INVALID_BUDGET_COVERAGE");
        }
    }
    for account in &accounts {
        let mut intervals = Vec::new();
        for coverage in context
            .coverage
            .iter()
            .filter(|c| &c.account_id == account && c.start <= end && c.end >= start)
        {
            intervals.push((ordinal(&coverage.start)?, ordinal(&coverage.end)?));
            if !receipt_ids.contains(&coverage.receipt_id) {
                receipt_ids.push(coverage.receipt_id.clone());
            }
        }
        intervals.sort();
        let mut cursor = ordinal(&start)?;
        for (first, last) in intervals {
            if first > cursor {
                break;
            }
            cursor = cursor.max(last + 1);
        }
        if cursor <= ordinal(&end)? {
            coverage_missing.push(account.clone());
        }
    }
    let mut held_record_ids = Vec::new();
    let mut undated_record_ids = Vec::new();
    let mut pending_record_ids = Vec::new();
    for row in context.activities.iter().filter(|r| r.active) {
        let date = row.posted_date.as_ref().or(row.effective_date.as_ref());
        match date {
            None => {
                undated_record_ids.push(row.record_id.clone());
                continue;
            }
            Some(d) if d < &start || d > &end => continue,
            _ => (),
        }
        if !row.posted {
            pending_record_ids.push(row.record_id.clone());
            continue;
        }
        let has_reviewed_split = split
            .lines
            .iter()
            .any(|l| l.record_id == row.record_id && l.set_id.is_some());
        if cash.review_required.contains(&row.record_id)
            || split.review_required.contains(&row.record_id)
            || (row.category_review_required && row.category_id.is_some() && !has_reviewed_split)
        {
            held_record_ids.push(row.record_id.clone());
        }
    }
    let mut lines = Vec::new();
    let mut totals = BTreeMap::new();
    // At most 1000 i64-cent parents/allocations; bounded sums fit exactly in i128.
    let mut income = 0i128;
    for line in split.lines {
        let row = records
            .get(line.record_id.as_str())
            .ok_or("INVALID_BUDGET_ACTIVITY")?;
        let Some(date) = row.posted_date.as_ref().or(row.effective_date.as_ref()) else {
            continue;
        };
        if date < &start || date > &end || held_record_ids.contains(&row.record_id) {
            continue;
        }
        let treatment = treatments
            .get(row.record_id.as_str())
            .copied()
            .ok_or("INVALID_BUDGET_ACTIVITY")?;
        if matches!(
            treatment,
            "internal_movement" | "neutral" | "investment_activity"
        ) {
            continue;
        }
        let is_income = treatment == "unmatched_inflow";
        let value = if is_income {
            cents(&line.value.amount)?
        } else {
            -cents(&line.value.amount)?
        };
        if is_income {
            income += value;
        } else {
            *totals.entry(line.category_id.clone()).or_insert(0i128) += value;
        }
        lines.push(Line {
            record_id: line.record_id,
            set_id: line.set_id,
            allocation_id: line.allocation_id,
            category_id: line.category_id,
            date: date.clone(),
            effective_date_fallback: row.posted_date.is_none(),
            income: is_income,
            value: money_from_cents(value),
        });
    }
    let assigned = context
        .allocations
        .iter()
        .filter(|a| a.month == context.month)
        .map(|a| Ok((Some(a.category_id.clone()), cents(&a.amount)?)))
        .collect::<Result<BTreeMap<_, _>, &'static str>>()?;
    for key in assigned.keys() {
        totals.entry(key.clone()).or_insert(0);
    }
    let assigned_total = assigned.values().sum::<i128>();
    let actual = totals.values().sum::<i128>();
    let envelopes = totals
        .into_iter()
        .map(|(category_id, actual)| {
            let assigned = *assigned.get(&category_id).unwrap_or(&0);
            Envelope {
                category_id,
                assigned: money_from_cents(assigned),
                actual: money_from_cents(actual),
                remaining: money_from_cents(assigned - actual),
            }
        })
        .collect();
    Ok(Report {
        month: context.month,
        policy: "no_rollover",
        available: !accounts.is_empty()
            && coverage_missing.is_empty()
            && held_record_ids.is_empty()
            && undated_record_ids.is_empty()
            && pending_record_ids.is_empty(),
        coverage_missing,
        held_record_ids,
        undated_record_ids,
        pending_record_ids,
        income: money_from_cents(income),
        assigned: money_from_cents(assigned_total),
        actual: money_from_cents(actual),
        remaining: money_from_cents(assigned_total - actual),
        unassigned_income: money_from_cents(income - assigned_total),
        after_spending: money_from_cents(income - actual),
        envelopes,
        lines,
        receipt_ids,
    })
}
