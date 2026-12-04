//! The household (people, filing status, state) shared by the retirement
//! and tax pages, and retirement plans for the core `retirement` engine.
//! Plans are stored in the `scenarios` table; projections use each
//! account's latest balance, so they follow every sync.

use crate::{Error, Result, Vault, invalid};
use aureum_core::{
    Cents,
    cockpit::{self, WhatIf},
    ingest::AccountKind,
    retirement::{self, Assumptions, Bucket, IncomeKind, Plan, PlanAccount, Stream},
};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const HOUSEHOLD_KEY: &str = "household";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HouseholdPerson {
    pub id: String,
    pub name: String,
    /// `YYYY-MM-DD`, or none until the owner enters it.
    pub birth_date: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Household {
    pub people: Vec<HouseholdPerson>,
    /// `married_filing_jointly` or `single`.
    pub filing_status: String,
    /// Two-letter state, such as `VA`.
    pub state: Option<String>,
    #[serde(default)]
    pub state_tax_override_bps: Option<u32>,
    /// Minimum starting monthly spending for a new retirement plan.
    #[serde(default)]
    pub monthly_spending_floor: Option<Cents>,
}

impl Default for Household {
    fn default() -> Self {
        let person = |id: &str, name: &str| HouseholdPerson {
            id: id.into(),
            name: name.into(),
            birth_date: None,
        };
        Household {
            people: vec![person("p1", "You"), person("p2", "Spouse")],
            filing_status: "married_filing_jointly".into(),
            state: None,
            state_tax_override_bps: None,
            monthly_spending_floor: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PlanRecord {
    pub id: i64,
    pub plan: Plan,
    pub updated_at: String,
    /// The plan the rest of Aureum follows: taxes, the January review and
    /// the Decum budget.
    pub active: bool,
}

/// Meta key holding the active plan's id.
const ACTIVE_PLAN: &str = "active_retirement_plan";

pub(crate) fn reassign_plan_accounts(
    tx: &rusqlite::Connection,
    from: i64,
    into: Option<i64>,
) -> Result<()> {
    let plans = tx
        .prepare("SELECT id, inputs_json FROM scenarios")?
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, json) in plans {
        let Ok(mut plan) = serde_json::from_str::<serde_json::Value>(&json) else {
            continue;
        };
        let Some(accounts) = plan.get_mut("accounts").and_then(|a| a.as_array_mut()) else {
            continue;
        };
        let Some(source) = accounts.iter().position(|a| a["account_id"] == from) else {
            continue;
        };
        // Keep the destination's settings when the plan already includes both accounts.
        if let Some(into) = into
            && !accounts.iter().any(|a| a["account_id"] == into)
        {
            accounts[source]["account_id"] = into.into();
        }
        accounts.retain(|a| a["account_id"] != from);
        tx.execute(
            "UPDATE scenarios SET inputs_json = ?1 WHERE id = ?2",
            params![plan.to_string(), id],
        )?;
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PlanTemplate {
    pub plan: Plan,
    /// What was guessed and should be checked.
    pub notes: Vec<String>,
}

/// Stock share for an investment account with no classified holdings.
const DEFAULT_STOCKS_PERCENT: f64 = 60.0;
/// Default payments for an income stream whose payout schedule is unknown.
const DEFAULT_PAYOUT_MONTHS: i64 = 120;
/// The yearly rate a payout balance is guessed to earn when no running payout
/// shows the real one.
const GUESSED_EARNS_PERCENT: f64 = 4.0;
/// The standard Medicare Part B premium for 2026, taken out of Social Security.
const PART_B_MONTHLY: i64 = 20_290;
/// Social Security raises announced for a coming year, in percent.
const ANNOUNCED_COLA: [(i32, f64); 1] = [(2027, 3.6)];
/// Deposits smaller than this are not looked at as retirement income.
const MIN_RECURRING_CENTS: i64 = 5_000;
/// Social Security deposits as banks usually describe them.
const SOCIAL_SECURITY_PATTERNS: [&str; 3] = ["%SSA TREAS%", "%SOC SEC%", "%SOCIAL SECURITY%"];

pub(crate) fn bucket(kind: AccountKind, tax_treatment: &str) -> Bucket {
    match (tax_treatment, kind) {
        ("traditional", _) => Bucket::Traditional,
        ("roth", _) => Bucket::Roth,
        ("hsa", _) => Bucket::Hsa,
        (_, k) if k.is_investment() => Bucket::Taxable,
        _ => Bucket::Cash,
    }
}

#[derive(Default)]
struct Recurring {
    /// (description, amount), largest first.
    fixed: Vec<(String, i64)>,
    /// Each rising run, newest first.
    rising: Vec<Rising>,
}

/// The latest payment of a run of rising payments.
struct Rising {
    date: String,
    amount: i64,
    /// Income-stream accounts the run was withdrawn from.
    accounts: Vec<i64>,
    /// The yearly rate the payout's balance earns, read from how much each
    /// payment rises over the one before (payment = previous x (1 + rate/12)).
    earns_percent: f64,
}

fn year_of(date: &str) -> Option<i32> {
    date.get(..4)?.parse().ok()
}

pub(crate) fn title_case(text: &str) -> String {
    text.split_whitespace()
        .map(|w| {
            let lower = w.to_lowercase();
            let mut chars = lower.chars();
            chars
                .next()
                .map(|c| c.to_uppercase().chain(chars).collect())
                .unwrap_or_default()
        })
        .collect::<Vec<String>>()
        .join(" ")
}

/// Months since year 0 for `YYYY-MM`.
fn month_number(month: &str) -> i64 {
    let y: i64 = month[..4].parse().unwrap_or(2000);
    let m: i64 = month[5..7].parse().unwrap_or(1);
    y * 12 + m - 1
}

fn add_months(month: &str, n: i64) -> String {
    let y: i64 = month[..4].parse().unwrap_or(2000);
    let m: i64 = month[5..7].parse().unwrap_or(1);
    let i = y * 12 + m - 1 + n;
    format!("{:04}-{:02}", i / 12, i % 12 + 1)
}

impl Vault {
    pub fn household(&self) -> Result<Household> {
        Ok(self
            .meta_get(HOUSEHOLD_KEY)?
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default())
    }

    pub fn save_household(&mut self, household: &Household) -> Result<()> {
        if household.people.is_empty() || household.people.len() > 2 {
            return invalid("A household has one or two people.");
        }
        for p in &household.people {
            if p.id.is_empty() || p.name.trim().is_empty() {
                return invalid("Each person needs a name.");
            }
            if let Some(d) = &p.birth_date {
                crate::check_date(d)?;
            }
        }
        if !["married_filing_jointly", "single"].contains(&household.filing_status.as_str()) {
            return invalid("Filing status must be married filing jointly or single.");
        }
        if household.filing_status == "married_filing_jointly" && household.people.len() != 2 {
            return invalid("Married filing jointly needs two people.");
        }
        if let Some(bps) = household.state_tax_override_bps {
            if bps > aureum_core::state_tax::MAX_OVERRIDE_BPS {
                return invalid("Enter a state effective rate from 0% to 100%.");
            }
            if household
                .state
                .as_deref()
                .and_then(aureum_core::state_tax::code)
                .is_none()
            {
                return invalid("Choose a state to use an effective rate.");
            }
        }
        if household
            .monthly_spending_floor
            .is_some_and(|c| c.is_negative() || c.0.checked_mul(12).is_none())
        {
            return invalid(
                "Enter a nonnegative monthly spending amount that fits in a yearly total.",
            );
        }
        let json = serde_json::to_string(household).map_err(|e| Error::Invalid(e.to_string()))?;
        self.meta_set(HOUSEHOLD_KEY, &json)
    }

    /// Latest balance of every account, for projections.
    pub fn latest_balances(&self) -> Result<BTreeMap<i64, Cents>> {
        Ok(self
            .accounts()?
            .into_iter()
            .filter_map(|a| Some((a.id, a.balance?)))
            .collect())
    }

    /// Positive deposits matching any of `patterns` (SQL LIKE, upper case)
    /// within 40 days of the newest one: (date, amount), newest first.
    fn recent_deposits(&self, patterns: &[String]) -> Result<Vec<(String, i64)>> {
        let mut found: Vec<(String, i64)> = Vec::new();
        let mut stmt = self.conn.prepare(
            "SELECT date, amount_cents FROM transactions
             WHERE amount_cents > 0 AND pending = 0
               AND replace(replace(upper(description), '  ', ' '), '  ', ' ') LIKE ?1
             ORDER BY date DESC LIMIT 24",
        )?;
        for pattern in patterns {
            let rows = stmt.query_map([pattern], |r| Ok((r.get(0)?, r.get(1)?)))?;
            for row in rows {
                found.push(row?);
            }
        }
        found.sort_by(|a, b| b.0.cmp(&a.0));
        let Some(newest) = found.first().map(|f| f.0.clone()) else {
            return Ok(found);
        };
        let cutoff: String =
            self.conn
                .query_row("SELECT date(?1, '-40 days')", [&newest], |r| r.get(0))?;
        found.retain(|f| f.0 >= cutoff);
        Ok(found)
    }

    /// Retirement income paid in the 120 days before the newest transaction
    /// (pending ones too),
    /// from deposits into bank accounts and withdrawals out of income-stream
    /// accounts together, matched by amount because bank text varies:
    /// - A withdrawal and the deposit of the same amount within 4 days are one
    ///   payment, and so is the same withdrawal showing on several
    ///   income-stream accounts (some plans report the whole participant on every account).
    /// - Deposits that match a withdrawal from another of the owner's bank
    ///   accounts are transfers (money out of a retirement account is a
    ///   payout); Social Security (by description or one of
    ///   its `benefits`) and small amounts are left out.
    /// - The same amount in 3 or more months is a fixed payment (a pension).
    /// - A run of 3 or more payments about a month apart, each a little
    ///   (0.05% to 1%) larger than the one before, is an installment payout.
    fn retirement_payments(&self, benefits: &[i64]) -> Result<Recurring> {
        struct Payment {
            date: String,
            amount: i64,
            description: String,
            /// Income-stream accounts it was withdrawn from.
            accounts: Vec<i64>,
            matched: bool,
        }
        let kinds: BTreeMap<i64, AccountKind> = self
            .accounts()?
            .into_iter()
            .map(|a| {
                (
                    a.id,
                    AccountKind::parse(&a.kind).unwrap_or(AccountKind::Other),
                )
            })
            .collect();
        let rows: Vec<(i64, String, String, i64)> = self
            .conn
            .prepare(
                "SELECT account_id, upper(trim(description)), date, amount_cents
                 FROM transactions
                 WHERE abs(amount_cents) >= ?1
                   AND date >= (SELECT date(max(date), '-120 days') FROM transactions)
                 ORDER BY date DESC, id",
            )?
            .query_map([MIN_RECURRING_CENTS], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let kind = |id: i64| kinds.get(&id).copied().unwrap_or(AccountKind::Other);
        let day = crate::import::day_number;
        let near = |a: &str, b: &str| (day(a) - day(b)).abs() <= 4;

        let mut payments: Vec<Payment> = Vec::new();
        for (account, _, date, amount) in rows
            .iter()
            .filter(|r| r.3 < 0 && kind(r.0).is_income_stream())
        {
            match payments
                .iter_mut()
                .find(|p| p.date == *date && p.amount == -amount)
            {
                Some(p) => {
                    if !p.accounts.contains(account) {
                        p.accounts.push(*account);
                    }
                }
                None => payments.push(Payment {
                    date: date.clone(),
                    amount: -amount,
                    description: String::new(),
                    accounts: vec![*account],
                    matched: false,
                }),
            }
        }
        let others: Vec<(i64, &str, i64)> = rows
            .iter()
            .filter(|r| {
                r.3 < 0
                    && matches!(
                        kind(r.0),
                        AccountKind::Checking | AccountKind::Savings | AccountKind::Cash
                    )
            })
            .map(|r| (r.0, r.2.as_str(), -r.3))
            .collect();
        for (account, description, date, amount) in rows.iter().filter(|r| r.3 > 0) {
            let k = kind(*account);
            if k.is_investment()
                || k.is_income_stream()
                || k.is_liability()
                || k == AccountKind::Property
            {
                continue;
            }
            let words = description.split_whitespace().collect::<Vec<_>>().join(" ");
            if benefits.contains(amount)
                || SOCIAL_SECURITY_PATTERNS
                    .iter()
                    .any(|p| words.contains(p.trim_matches('%')))
            {
                continue;
            }
            if let Some(p) = payments.iter_mut().find(|p| {
                !p.matched && !p.accounts.is_empty() && p.amount == *amount && near(&p.date, date)
            }) {
                // The cash arriving: its date and the bank's name for it.
                p.matched = true;
                p.date = date.clone();
                p.description = words;
                continue;
            }
            if others
                .iter()
                .any(|(other, d, a)| other != account && a == amount && near(d, date))
            {
                continue;
            }
            payments.push(Payment {
                date: date.clone(),
                amount: *amount,
                description: words,
                accounts: Vec::new(),
                matched: true,
            });
        }
        payments.sort_by(|a, b| b.date.cmp(&a.date));

        let mut found = Recurring::default();
        // Payment dates drift (the 29th one month, the 1st the next), so
        // count payments at least 20 days apart, not calendar months.
        let mut by_amount: BTreeMap<i64, (BTreeSet<&str>, &str)> = BTreeMap::new();
        for p in &payments {
            let e = by_amount
                .entry(p.amount)
                .or_insert_with(|| (BTreeSet::new(), ""));
            e.0.insert(&p.date);
            if e.1.is_empty() {
                e.1 = &p.description;
            }
        }
        for (amount, (dates, description)) in &by_amount {
            let mut last: Option<&str> = None;
            let mut count = 0;
            for d in dates {
                if last.is_none_or(|l| day(d) - day(l) >= 20) {
                    count += 1;
                    last = Some(d);
                }
            }
            if count >= 3 {
                found.fixed.push((description.to_string(), *amount));
            }
        }
        let fixed: Vec<i64> = found.fixed.iter().map(|f| f.1).collect();
        // Newest first: each payment not yet in a run may start one, walking
        // back to a slightly smaller payment about a month earlier.
        let rest: Vec<&Payment> = payments
            .iter()
            .filter(|p| !fixed.contains(&p.amount))
            .collect();
        let mut used = vec![false; rest.len()];
        for head in 0..rest.len() {
            if used[head] {
                continue;
            }
            let mut chain = vec![head];
            for i in head + 1..rest.len() {
                let last = rest[chain[chain.len() - 1]];
                let ratio = last.amount as f64 / rest[i].amount as f64;
                let gap = day(&last.date) - day(&rest[i].date);
                if !used[i] && (1.0005..=1.01).contains(&ratio) && (20..=40).contains(&gap) {
                    chain.push(i);
                }
            }
            if chain.len() >= 3 {
                let mut accounts: Vec<i64> = Vec::new();
                for &i in &chain {
                    used[i] = true;
                    for a in &rest[i].accounts {
                        if !accounts.contains(a) {
                            accounts.push(*a);
                        }
                    }
                }
                // The latest three rises, middle one: a rate is reset each
                // January, and the newest rises show this year's.
                let mut rises: Vec<f64> = chain
                    .windows(2)
                    .take(3)
                    .map(|w| rest[w[0]].amount as f64 / rest[w[1]].amount as f64 - 1.0)
                    .collect();
                rises.sort_by(f64::total_cmp);
                let earns_percent = (rises[rises.len() / 2] * 1200.0 * 100.0).round() / 100.0;
                found.rising.push(Rising {
                    date: rest[head].date.clone(),
                    amount: rest[head].amount,
                    accounts,
                    earns_percent,
                });
            }
        }
        // Largest first.
        found.fixed.sort_by_key(|f| std::cmp::Reverse(f.1));
        Ok(found)
    }

    /// A plan filled in from the accounts, household and recent deposits.
    pub fn retirement_template(&self) -> Result<PlanTemplate> {
        self.retirement_template_with_spending(None)
    }

    pub(crate) fn retirement_template_with_spending(
        &self,
        starter_spending: Option<Cents>,
    ) -> Result<PlanTemplate> {
        let today = crate::today();
        let this_year = year_of(&today).unwrap_or(2026);
        let this_month = &today[..7];
        let household = self.household()?;
        let mut notes = Vec::new();

        let joint = household.filing_status == "married_filing_jointly";
        let people: Vec<retirement::Person> = household
            .people
            .iter()
            .take(if joint { 2 } else { 1 })
            .map(|p| retirement::Person {
                id: p.id.clone(),
                name: p.name.clone(),
                birth_year: p
                    .birth_date
                    .as_deref()
                    .and_then(year_of)
                    .unwrap_or(this_year - 70),
                through_age: None,
            })
            .collect();
        if household.people.iter().any(|p| p.birth_date.is_none()) {
            notes.push("Birth years are a guess of age 70. Set birth dates under Household; RMDs depend on them.".into());
        }
        let owner = people[0].id.clone();

        let stocks = self.account_stock_percent()?;
        let gains = self.account_gain_percent()?;
        let mut accounts = Vec::new();
        let mut streams = Vec::new();
        for a in self.accounts()?.into_iter().filter(|a| !a.archived) {
            let kind = AccountKind::parse(&a.kind).unwrap_or(AccountKind::Other);
            if kind.is_liability() || kind == AccountKind::Property {
                continue;
            }
            let balance = a.balance.unwrap_or(Cents::ZERO);
            if kind.is_income_stream() {
                // An empty one has nothing left to pay.
                if balance.0 > 0 {
                    streams.push((a, balance));
                }
                continue;
            }
            let bucket = bucket(kind, &a.tax_treatment);
            // Empty cash and taxable accounts stay: surplus income needs somewhere to go.
            if balance.0 <= 0 && !matches!(bucket, Bucket::Cash | Bucket::Taxable) {
                continue;
            }
            accounts.push(PlanAccount {
                account_id: a.id,
                name: a.name,
                owner: owner.clone(),
                bucket,
                stocks_percent: match bucket {
                    Bucket::Cash => 0.0,
                    _ => stocks.get(&a.id).copied().unwrap_or(DEFAULT_STOCKS_PERCENT),
                },
                gain_percent: match bucket {
                    Bucket::Taxable => gains.get(&a.id).copied(),
                    _ => None,
                },
                inherited: false,
            });
        }
        if accounts.is_empty() {
            return invalid("Add an account with a balance before making a plan.");
        }
        if people.len() > 1 && accounts.iter().any(|a| a.bucket == Bucket::Traditional) {
            notes.push("Every account starts out owned by the first person. Set the owner of each traditional IRA or 401(k), because RMDs follow the owner's age.".into());
        }
        let unclassified: Vec<&str> = accounts
            .iter()
            .filter(|a| a.bucket != Bucket::Cash && !stocks.contains_key(&a.account_id))
            .map(|a| a.name.as_str())
            .collect();
        if !unclassified.is_empty() {
            notes.push(format!(
                "These accounts have no classified holdings, so they are set to 60% stocks: {}.",
                unclassified.join(", ")
            ));
        }

        let no_basis: Vec<&str> = accounts
            .iter()
            .filter(|a| a.bucket == Bucket::Taxable && a.gain_percent.is_none())
            .map(|a| a.name.as_str())
            .collect();
        if !no_basis.is_empty() {
            notes.push(format!(
                "No cost basis is known for these taxable accounts, so their withdrawals realize no gains; enter a gain % if they have one: {}.",
                no_basis.join(", ")
            ));
        }

        let mut income = Vec::new();
        let mut benefits = Vec::new();
        if starter_spending.is_none() {
            let patterns: Vec<String> = SOCIAL_SECURITY_PATTERNS
                .iter()
                .map(|s| s.to_string())
                .collect();
            for (_, amount) in self.recent_deposits(&patterns)? {
                if !benefits.contains(&amount) {
                    benefits.push(amount);
                }
            }
            // Larger benefit first; the owner of each is a guess the note asks to check.
            benefits.sort_unstable_by(|a, b| b.cmp(a));
            for (i, amount) in benefits.iter().take(people.len()).enumerate() {
                income.push(Stream {
                    id: format!("ss{}", i + 1),
                    name: format!("Social Security ({})", people[i].name),
                    kind: IncomeKind::SocialSecurity,
                    owner: people[i].id.clone(),
                    monthly: Cents(*amount + PART_B_MONTHLY),
                    start: "2000-01".into(),
                    end: None,
                    cola: true,
                    earns_percent: None,
                    already_paying: None,
                });
            }
            if benefits.is_empty() {
                notes.push(
                    "No Social Security deposits were found. Add each benefit under Income.".into(),
                );
            } else {
                notes.push(format!("Social Security is the amount deposited plus the standard Medicare Part B premium ({}) taken out of it, because the whole benefit is taxed; the premium is paid as spending. If yours is higher because of IRMAA, change the premium under Assumptions and add the difference to each benefit. The larger benefit is given to the first person; swap them if that is wrong.", Cents(PART_B_MONTHLY)));
            }
        }

        let recurring = if starter_spending.is_none() || !streams.is_empty() {
            self.retirement_payments(&benefits)?
        } else {
            Recurring::default()
        };
        if starter_spending.is_none() {
            for (n, (description, amount)) in recurring.fixed.iter().enumerate() {
                income.push(Stream {
                    id: format!("pension{}", n + 1),
                    name: format!("Pension ({})", title_case(description)),
                    kind: IncomeKind::Pension,
                    owner: owner.clone(),
                    monthly: Cents(*amount),
                    start: "2000-01".into(),
                    end: None,
                    cola: false,
                    earns_percent: None,
                    already_paying: None,
                });
            }
            if !recurring.fixed.is_empty() {
                notes.push("Deposits of the same amount every month are added as pensions, paid for life with no inflation raise. Check whether each one rises with inflation, whose it is, and remove any that are not retirement income.".into());
            }
        }

        // Payouts pay the balance left / payments left while the balance earns
        // a fixed rate, so each payment is the one before times 1 + rate / 12.
        // A run of rising payments is a payout already running. It belongs to
        // the smallest balance among the accounts it came out of (the feed
        // may show it on all of them), else to the smallest balance left,
        // the one most likely to have started first.
        streams.sort_by_key(|(_, balance)| balance.0);
        // A payout not yet running is taken to earn what running ones do
        // (usually the same plan's fund), else a guess.
        let seen_rate = (!recurring.rising.is_empty()).then(|| {
            let sum: f64 = recurring.rising.iter().map(|r| r.earns_percent).sum();
            (sum / recurring.rising.len() as f64 * 100.0).round() / 100.0
        });
        let mut runs: BTreeMap<i64, (String, i64, f64)> = BTreeMap::new();
        for run in recurring.rising {
            let owner = streams
                .iter()
                .filter(|(a, _)| !runs.contains_key(&a.id))
                .find(|(a, _)| run.accounts.contains(&a.id))
                .or_else(|| streams.iter().find(|(a, _)| !runs.contains_key(&a.id)))
                .map(|(a, _)| a.id);
            if let Some(id) = owner {
                runs.insert(id, (run.date, run.amount, run.earns_percent));
            }
        }
        for (n, (a, balance)) in streams.into_iter().enumerate() {
            let paid = runs.remove(&a.id);
            let found = paid.is_some();
            let earns_percent = paid
                .as_ref()
                .map(|p| p.2)
                .or(seen_rate)
                .unwrap_or(GUESSED_EARNS_PERCENT);
            let growth = 1.0 + earns_percent / 1200.0;
            let (monthly, start, months) = match paid {
                Some((date, amount, _)) => {
                    // The bank can lag the balance: payments made by the
                    // balance's date are taken as paid, so the next one is
                    // the month after both, a month's interest larger for
                    // each month since the latest one seen.
                    let as_of = a.balance_as_of.clone().unwrap_or_else(|| date.clone());
                    let start = add_months(&date.as_str().max(as_of.as_str())[..7], 1);
                    let gap = month_number(&start) - month_number(&date[..7]);
                    let next = amount as f64 * growth.powi(gap as i32);
                    // Each payment is balance / payments left, with the balance
                    // earning a month's interest before it is paid; a balance
                    // from before the latest payment still includes it.
                    let mut months = (balance.0 as f64 * growth / next).round() as i64;
                    if as_of < date {
                        months -= 1;
                    }
                    (next.round() as i64, start, months.clamp(1, 600))
                }
                None => {
                    // Starts next January, with the balance grown to mid-January.
                    let start = format!("{}-01", this_year + 1);
                    let days = crate::import::day_number(&format!("{start}-15"))
                        - crate::import::day_number(&today);
                    let grown = balance.0 as f64 * growth.powf(days.max(0) as f64 / 30.44);
                    (
                        (grown / DEFAULT_PAYOUT_MONTHS as f64).round() as i64,
                        start,
                        DEFAULT_PAYOUT_MONTHS,
                    )
                }
            };
            notes.push(format!(
                "{}: {} payments from {} to {}, starting at {} a month and rising {}% a year as the balance earns interest, is an estimate from the balance{}{}. Check the dates and rate against a statement.",
                a.name,
                months,
                start,
                add_months(&start, months - 1),
                Cents(monthly),
                earns_percent,
                if found { " and the latest payment" } else { "" },
                match (found, seen_rate) {
                    (true, _) => ", with the rate read from how much each payment rose",
                    (false, Some(_)) => ", with the rate your running payout earns",
                    (false, None) => ", with a guessed rate",
                }
            ));
            income.push(Stream {
                id: format!("stream{}", n + 1),
                name: a.name,
                kind: IncomeKind::DeferredComp,
                owner: owner.clone(),
                monthly: Cents(monthly),
                end: Some(add_months(&start, months - 1)),
                start,
                cola: false,
                earns_percent: Some(earns_percent),
                already_paying: Some(found),
            });
        }

        let monthly_spending = if let Some(observed) = starter_spending {
            observed.max(household.monthly_spending_floor.unwrap_or(Cents::ZERO))
        } else {
            let to = add_months(this_month, -1);
            let flows = self.cash_flow(&add_months(this_month, -3), &to)?;
            let expenses: i64 = flows.iter().map(|m| m.expenses.0).sum();
            let average = (expenses > 0).then(|| Cents(expenses / flows.len() as i64));
            if let Some(floor) = household
                .monthly_spending_floor
                .filter(|floor| average.is_none_or(|amount| *floor > amount))
            {
                notes.push(
                    "Starting spending uses the target monthly floor saved under Household.".into(),
                );
                floor
            } else if let Some(average) = average {
                notes.push("Spending is your average for the last 3 full months of categorized expenses. It grows as more transactions are categorized.".into());
                average
            } else {
                notes.push("Spending is a placeholder until transactions are categorized.".into());
                Cents(600_000)
            }
        };

        let youngest = people
            .iter()
            .map(|p| p.birth_year)
            .max()
            .unwrap_or(this_year - 70);
        let first_year = this_year + 1;
        Ok(PlanTemplate {
            plan: Plan {
                name: "Current plan".into(),
                dollars_year: this_year,
                first_year,
                years: (youngest + 100 - first_year).clamp(5, 60) as u32,
                people,
                accounts,
                income,
                monthly_spending,
                assumptions: Assumptions {
                    next_cola_percent: ANNOUNCED_COLA
                        .iter()
                        .find(|(year, _)| *year == this_year + 1)
                        .map(|(_, percent)| *percent),
                    ..Assumptions::default()
                },
                withdrawal_order: Bucket::DEFAULT_ORDER.to_vec(),
                roth_conversions: vec![],
                state: household.state.clone(),
                state_tax_override_bps: None,
                filing_status: Some(household.filing_status.clone()),
                survivor_spending_percent: retirement::SURVIVOR_SPENDING_PERCENT,
                spending: retirement::Spending::default(),
                part_b_monthly: (!benefits.is_empty()).then_some(Cents(PART_B_MONTHLY)),
                two_budgets: None,
            },
            notes,
        })
    }

    /// Unrealized gain as a share of value, by account, over holdings with a
    /// known cost basis. Losses count as no gain.
    fn account_gain_percent(&self) -> Result<BTreeMap<i64, f64>> {
        let mut sums: BTreeMap<i64, (i64, i64)> = BTreeMap::new();
        for h in self.investments()?.holdings {
            if let Some(basis) = h.cost_basis {
                let e = sums.entry(h.account_id).or_default();
                e.0 += h.value.0;
                e.1 += basis.0;
            }
        }
        Ok(sums
            .into_iter()
            .filter(|(_, (value, _))| *value > 0)
            .map(|(id, (value, basis))| {
                let gain = 100.0 * (value - basis) as f64 / value as f64;
                (id, (gain.clamp(0.0, 100.0) * 10.0).round() / 10.0)
            })
            .collect())
    }

    pub fn retirement_plans(&self) -> Result<Vec<PlanRecord>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, inputs_json, updated_at FROM scenarios ORDER BY name")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let active: Option<i64> = self.meta_get(ACTIVE_PLAN)?.and_then(|s| s.parse().ok());
        let mut out = Vec::new();
        for row in rows {
            let (id, json, updated_at) = row?;
            // Scenarios from the earlier planner have another shape and are skipped.
            if let Ok(mut plan) = serde_json::from_str::<Plan>(&json) {
                mark_running_payouts(&mut plan, &updated_at);
                out.push(PlanRecord {
                    id,
                    plan,
                    updated_at,
                    active: active == Some(id),
                });
            }
        }
        Ok(out)
    }

    /// Saves a new plan (id 0) or replaces one.
    pub fn save_retirement_plan(&mut self, id: i64, plan: &Plan) -> Result<i64> {
        retirement::validate(plan).map_err(Error::Invalid)?;
        let mut plan = plan.clone();
        mark_running_payouts(&mut plan, &crate::now_utc());
        let plan = &plan;
        let json = serde_json::to_string(plan).map_err(|e| Error::Invalid(e.to_string()))?;
        let now = crate::now_utc();
        if id == 0 {
            self.conn.execute(
                "INSERT INTO scenarios (name, inputs_json, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)",
                params![plan.name, json, now],
            )?;
            let id = self.conn.last_insert_rowid();
            // The first plan saved becomes the active one until another is chosen.
            if !self.retirement_plans()?.iter().any(|p| p.active) {
                self.meta_set(ACTIVE_PLAN, &id.to_string())?;
            }
            return Ok(id);
        }
        let n = self.conn.execute(
            "UPDATE scenarios SET name = ?1, inputs_json = ?2, updated_at = ?3 WHERE id = ?4",
            params![plan.name, json, now, id],
        )?;
        if n == 0 {
            return Err(Error::Missing("That plan"));
        }
        Ok(id)
    }

    pub fn delete_retirement_plan(&mut self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM scenarios WHERE id = ?1", [id])?;
        if self.meta_get(ACTIVE_PLAN)?.as_deref() == Some(id.to_string().as_str()) {
            self.meta_delete(ACTIVE_PLAN)?;
        }
        Ok(())
    }

    /// Makes a saved plan the one Aureum follows.
    pub fn set_active_retirement_plan(&mut self, id: i64) -> Result<()> {
        if !self.retirement_plans()?.iter().any(|p| p.id == id) {
            return Err(Error::Missing("That plan"));
        }
        self.meta_set(ACTIVE_PLAN, &id.to_string())
    }

    /// The plan marked active, or the most recently saved one when none is.
    pub fn active_retirement_plan(&self) -> Result<Option<PlanRecord>> {
        let plans = self.retirement_plans()?;
        let marked = plans.iter().position(|p| p.active);
        Ok(match marked {
            Some(i) => plans.into_iter().nth(i),
            None => plans
                .into_iter()
                .max_by(|a, b| a.updated_at.cmp(&b.updated_at)),
        })
    }

    fn plan_with_household_rate(&self, plan: &Plan) -> Result<Plan> {
        Ok(Plan {
            state_tax_override_bps: self.household()?.state_tax_override_bps,
            ..plan.clone()
        })
    }

    /// Save only the confirmed cockpit edits to the plan that was previewed.
    pub fn apply_decumulation_cockpit(
        &mut self,
        id: i64,
        previewed_plan: &Plan,
        upcoming_year: i32,
        overrides: WhatIf,
    ) -> Result<Plan> {
        let Some(record) = self.active_retirement_plan()? else {
            return Err(Error::Missing("The active retirement plan"));
        };
        if record.id != id || &record.plan != previewed_plan {
            return invalid(
                "The active plan changed. Reopen the cockpit and review the updated plan before saving.",
            );
        }
        let updated = cockpit::plan_with_saved_changes(&record.plan, upcoming_year, overrides)
            .map_err(Error::Invalid)?;
        self.save_retirement_plan(id, &updated)?;
        Ok(updated)
    }

    pub fn retirement_projection(&self, plan: &Plan) -> Result<retirement::Projection> {
        retirement::project(
            &self.plan_with_household_rate(plan)?,
            &self.latest_balances()?,
        )
        .map_err(Error::Invalid)
    }

    /// The highest first-year Decum rate the plan pays out in 9 market
    /// paths of 10.
    pub fn sustainable_decum_rate(&self, plan: &Plan) -> Result<Option<f64>> {
        retirement::sustainable_decum_rate(
            &self.plan_with_household_rate(plan)?,
            &self.latest_balances()?,
            retirement::DECUM_TARGET_PERCENT,
        )
        .map_err(Error::Invalid)
    }

    pub fn retirement_monte_carlo(&self, plan: &Plan, seed: u64) -> Result<retirement::MonteCarlo> {
        retirement::monte_carlo(
            &self.plan_with_household_rate(plan)?,
            &self.latest_balances()?,
            seed,
        )
        .map_err(Error::Invalid)
    }
}

/// Records, once, whether each payout was already paying when the plan was
/// drafted: one starting by the month after `as_of` was drafted from its
/// next payment. Later saves keep the answer, so a plan saved again in
/// January doesn't turn a payout that starts then into one already running.
fn mark_running_payouts(plan: &mut Plan, as_of: &str) {
    let drafted = as_of.get(..7).unwrap_or("");
    let next = add_months(drafted, 1);
    for s in &mut plan.income {
        if s.earns_percent.is_some() && s.already_paying.is_none() {
            s.already_paying = Some(s.start.as_str() <= next.as_str());
        }
    }
}
