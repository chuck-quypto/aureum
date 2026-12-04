//! The RMD tracker: for each traditional account, this year's required
//! minimum distribution, what has come out so far, what is left and when
//! it is due, with the first-year rules for whoever reaches RMD age first.
//!
//! The required amount is the account's balance on 31 December of the year
//! before over the Uniform Lifetime Table divisor, unless the owner typed
//! the custodian's figure. What has come out is the account's outflows
//! categorized as transfers, unless the owner typed it.

use crate::{Error, Result, Vault, invalid};
use aureum_core::{
    Cents,
    retirement::{Bucket, rmd_age},
    tax_year::rmd_required,
};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque, hash_map::Entry};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct RmdFigures {
    /// The custodian's required amount.
    #[serde(default)]
    pub required: Option<Cents>,
    /// Taken so far this year.
    #[serde(default)]
    pub taken: Option<Cents>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct RmdAccount {
    pub account_id: i64,
    pub name: String,
    pub institution: Option<String>,
    pub owner: String,
    /// Balance on 31 December of the year before.
    pub prior_year_end: Option<Cents>,
    pub required: Cents,
    pub required_source: String,
    /// The observed calculation using confirmed transfer receipts.
    #[serde(skip)]
    pub taken: Cents,
    pub taken_source: String,
    #[serde(skip)]
    pub remaining: Cents,
    #[serde(rename = "taken")]
    pub confirmed_taken: Option<Cents>,
    #[serde(rename = "remaining")]
    pub confirmed_remaining: Option<Cents>,
    pub rollover_warning: Option<String>,
    pub entered: RmdFigures,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct RmdPerson {
    pub id: String,
    pub name: String,
    pub birth_year: i32,
    /// Age reached this year.
    pub age: i32,
    pub rmd_age: i32,
    /// The year of the first RMD.
    pub first_year: i32,
    pub required: Cents,
    #[serde(skip)]
    pub taken: Cents,
    #[serde(skip)]
    pub remaining: Cents,
    #[serde(rename = "taken")]
    pub confirmed_taken: Option<Cents>,
    #[serde(rename = "remaining")]
    pub confirmed_remaining: Option<Cents>,
    /// `YYYY-MM-DD`, or none when nothing is due this year.
    pub deadline: Option<String>,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct RmdTracker {
    pub year: i32,
    pub as_of: String,
    pub people: Vec<RmdPerson>,
    pub accounts: Vec<RmdAccount>,
    pub notes: Vec<String>,
}

fn figures_key(year: i32) -> String {
    format!("rmds:{year}")
}

fn parse_figures(json: &str) -> Result<BTreeMap<i64, RmdFigures>> {
    serde_json::from_str(json)
        .map_err(|_| Error::Invalid("The saved RMD figures could not be read.".into()))
}

struct Withdrawal {
    account: i64,
    date: String,
    day: i64,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum CreditWindow {
    Year,
    Early,
    Late,
    PriorOrEarly,
    PriorAndYear,
}

#[derive(Clone, Copy, Default)]
struct Credit {
    min: i64,
    observed: i64,
    max: i64,
}

impl Credit {
    fn add(&mut self, amount: i64, counts: [usize; 3]) -> Result<()> {
        for (total, count) in [&mut self.min, &mut self.observed, &mut self.max]
            .into_iter()
            .zip(counts)
        {
            *total = i64::try_from(i128::from(*total) + i128::from(amount) * count as i128)
                .map_err(|_| {
                    Error::Invalid("The total distributions exceed the supported amount.".into())
                })?;
        }
        Ok(())
    }
}

/// Follow alternating withdrawals and receipts to a free receipt.
fn pair_rollover(start: usize, candidates: &[Vec<usize>], paired: &mut [Option<usize>]) {
    let mut queue = VecDeque::from([start]);
    let mut parents = HashMap::new();
    while let Some(current) = queue.pop_front() {
        for &receipt in &candidates[current] {
            if let Some(other) = paired[receipt] {
                if let Entry::Vacant(parent) = parents.entry(other) {
                    parent.insert((current, receipt));
                    queue.push_back(other);
                }
            } else {
                paired[receipt] = Some(current);
                let mut moved = current;
                while let Some((previous, via)) = parents.remove(&moved) {
                    paired[via] = Some(previous);
                    moved = previous;
                }
                return;
            }
        }
    }
}

fn match_rollovers(
    candidates: &[Vec<usize>],
    receipts: usize,
    withdrawals: impl IntoIterator<Item = usize>,
) -> Vec<usize> {
    let mut paired = vec![None; receipts];
    for index in withdrawals {
        pair_rollover(index, candidates, &mut paired);
    }
    paired.into_iter().flatten().collect()
}

pub(crate) fn reassign_rmd_figures(conn: &Connection, from: i64, into: Option<i64>) -> Result<()> {
    let years = conn
        .prepare("SELECT key, value FROM meta WHERE key GLOB 'rmds:*'")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (key, json) in years {
        let mut all = parse_figures(&json)?;
        let Some(source) = all.remove(&from) else {
            continue;
        };
        if let Some(into) = into {
            let dest = all.entry(into).or_default();
            for (field, moved, kept) in [
                ("required", source.required, &mut dest.required),
                ("taken", source.taken, &mut dest.taken),
            ] {
                if let Some(amount) = moved {
                    if kept.is_some_and(|old| old != amount) {
                        let year = key.trim_start_matches("rmds:");
                        return invalid(format!(
                            "The two accounts have different {field} RMD figures for {year}. Correct or clear one figure before merging."
                        ));
                    }
                    *kept = Some(amount);
                }
            }
        }
        let json = serde_json::to_string(&all).map_err(|e| Error::Invalid(e.to_string()))?;
        conn.execute(
            "UPDATE meta SET value = ?2 WHERE key = ?1",
            params![key, json],
        )?;
    }
    Ok(())
}

impl Vault {
    fn rmd_figures(&self, year: i32) -> Result<BTreeMap<i64, RmdFigures>> {
        self.meta_get(&figures_key(year))?
            .map_or_else(|| Ok(BTreeMap::new()), |json| parse_figures(&json))
    }

    /// Saves the custodian's required amount and what was taken for one
    /// account's year; none clears a figure.
    pub fn save_rmd_figures(
        &mut self,
        year: i32,
        account_id: i64,
        figures: RmdFigures,
    ) -> Result<()> {
        if figures.required.is_some_and(|c| c.is_negative())
            || figures.taken.is_some_and(|c| c.is_negative())
        {
            return Err(crate::Error::Invalid(
                "RMD figures can't be negative.".into(),
            ));
        }
        self.account(account_id)?;
        let mut all = self.rmd_figures(year)?;
        if figures == RmdFigures::default() {
            all.remove(&account_id);
        } else {
            all.insert(account_id, figures);
        }
        let json = serde_json::to_string(&all).map_err(|e| crate::Error::Invalid(e.to_string()))?;
        self.meta_set(&figures_key(year), &json)
    }

    /// Find the range of distributions each account can be credited with across
    /// valid rollover matches, including possible matches to uncategorized receipts.
    fn distribution_credit(
        &self,
        first_years: &BTreeMap<i64, i32>,
        year: i32,
    ) -> Result<BTreeMap<(i64, CreditWindow), Credit>> {
        use CreditWindow::*;
        let start = format!("{}-01-01", year - 1);
        let end = format!("{}-04-01", year + 1);
        let jan = format!("{year}-01-01");
        let april = format!("{year}-04-01");
        let dec = format!("{year}-12-31");
        let credit_windows = |w: &Withdrawal| -> &[CreditWindow] {
            let first_year = first_years[&w.account];
            let date = w.date.as_str();
            let deadline = if first_year == year { &end } else { &dec };
            if first_year == year - 1 {
                if (start.as_str()..jan.as_str()).contains(&date) {
                    &[PriorOrEarly, PriorAndYear]
                } else if (jan.as_str()..=april.as_str()).contains(&date) {
                    &[Year, Early, PriorOrEarly, PriorAndYear]
                } else if (april.as_str()..=dec.as_str()).contains(&date) {
                    &[Year, Late, PriorAndYear]
                } else {
                    &[]
                }
            } else if (jan.as_str()..=deadline.as_str()).contains(&date) {
                &[Year]
            } else {
                &[]
            }
        };
        let mut receipts = BTreeMap::<i64, Vec<(i64, i64, bool)>>::new();
        let mut stmt = self.conn.prepare(
            "SELECT t.account_id, CAST(julianday(t.date) AS INTEGER),
                    coalesce(s.amount_cents, t.amount_cents), coalesce(c.kind = 'transfer', 0)
             FROM transactions t JOIN accounts a ON a.id = t.account_id
             LEFT JOIN splits s ON s.transaction_id = t.id
             LEFT JOIN categories c ON c.id = CASE WHEN s.transaction_id IS NULL THEN t.category_id ELSE s.category_id END
             WHERE a.tax_treatment = 'traditional' AND t.pending = 0
               AND (c.kind = 'transfer' OR (s.transaction_id IS NULL AND t.category_id IS NULL))
               AND coalesce(s.amount_cents, t.amount_cents) > 0
               AND t.date BETWEEN date(?1, '-10 days') AND date(?2, '+10 days')
             ORDER BY t.date, t.id, s.position",
        )?;
        let mut rows = stmt.query(params![start, end])?;
        while let Some(r) = rows.next()? {
            receipts
                .entry(r.get(2)?)
                .or_default()
                .push((r.get(0)?, r.get(1)?, r.get(3)?));
        }
        let mut withdrawals = self.conn.prepare(
            "SELECT account_id, date, CAST(julianday(date) AS INTEGER), -amount_cents
             FROM posted_transfers WHERE amount_cents < 0
               AND date BETWEEN date(?1, '-5 days') AND date(?2, '+5 days')
             ORDER BY date, transaction_id",
        )?;
        let mut rows = withdrawals.query(params![start, end])?;
        let mut by_amount = BTreeMap::<i64, Vec<Withdrawal>>::new();
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            if first_years.contains_key(&id) {
                by_amount.entry(r.get(3)?).or_default().push(Withdrawal {
                    account: id,
                    date: r.get(1)?,
                    day: r.get(2)?,
                });
            }
        }
        let mut totals = BTreeMap::<_, Credit>::new();
        for (amount, withdrawals) in by_amount {
            let legs = receipts.get(&amount).map(Vec::as_slice).unwrap_or_default();
            let possible: Vec<_> = withdrawals
                .iter()
                .map(|w| {
                    let first = legs.partition_point(|&(_, day, _)| day < w.day - 5);
                    let end = legs.partition_point(|&(_, day, _)| day <= w.day + 5);
                    let mut choices: Vec<_> =
                        (first..end).filter(|&i| legs[i].0 != w.account).collect();
                    choices.sort_by_key(|&i| legs[i].1.abs_diff(w.day));
                    choices
                })
                .collect();
            let confirmed: Vec<Vec<_>> = possible
                .iter()
                .map(|choices| choices.iter().copied().filter(|&i| legs[i].2).collect())
                .collect();
            let all = 0..withdrawals.len();
            let paired = match_rollovers(&confirmed, legs.len(), all.clone());
            let mut members = BTreeMap::<_, Vec<usize>>::new();
            for (i, w) in withdrawals.iter().enumerate() {
                for &window in credit_windows(w) {
                    members.entry((w.account, window)).or_default().push(i);
                }
            }
            for (key, inside) in members {
                let in_window = |i| inside.binary_search(&i).is_ok();
                let observed = paired.iter().copied().filter(|&i| in_window(i)).count();
                // A maximum pairing of either subset can be extended to a maximum
                // pairing overall without unmatching any withdrawal in that subset.
                let most = if observed == inside.len() {
                    observed
                } else {
                    match_rollovers(&possible, legs.len(), inside.iter().copied()).len()
                };
                let least = if observed == 0 {
                    0
                } else {
                    paired.len()
                        - match_rollovers(
                            &confirmed,
                            legs.len(),
                            all.clone().filter(|&i| !in_window(i)),
                        )
                        .len()
                };
                totals.entry(key).or_default().add(
                    amount,
                    [
                        inside.len() - most,
                        inside.len() - observed,
                        inside.len() - least,
                    ],
                )?;
            }
        }
        Ok(totals)
    }

    pub fn rmd_tracker(&self, year: i32, today: &str) -> Result<RmdTracker> {
        use CreditWindow::*;
        crate::check_date(today)?;
        if !(2000..=2100).contains(&year) {
            return Err(crate::Error::Invalid(
                "The year must be 2000 to 2100.".into(),
            ));
        }
        let (mut plan, mut notes) = self.plan_for_tax_year()?;
        // Birth dates set under Household since the plan was saved win.
        let household = self.household()?;
        for p in &mut plan.people {
            if let Some(born) = household
                .people
                .iter()
                .find(|h| h.id == p.id)
                .and_then(|h| h.birth_date.as_deref())
                .and_then(|d| d.get(..4)?.parse().ok())
            {
                p.birth_year = born;
            }
        }
        let entered = self.rmd_figures(year)?;
        let end = format!("{year}-12-31");
        let first_years: BTreeMap<_, _> = plan
            .people
            .iter()
            .map(|p| (p.id.as_str(), p.birth_year + rmd_age(p.birth_year)))
            .collect();
        let traditional = plan
            .accounts
            .iter()
            .filter(|a| a.bucket == Bucket::Traditional)
            .filter_map(|a| Some((a.account_id, *first_years.get(a.owner.as_str())?)))
            .collect();
        let distributions = self.distribution_credit(&traditional, year)?;
        let mut accounts = Vec::new();
        for a in plan
            .accounts
            .iter()
            .filter(|a| a.bucket == Bucket::Traditional)
        {
            let Some(owner) = plan.people.iter().find(|p| p.id == a.owner) else {
                continue;
            };
            let account = self.account(a.account_id)?;
            let kind = aureum_core::ingest::AccountKind::parse(&account.kind)
                .unwrap_or(aureum_core::ingest::AccountKind::Other);
            let year_end = format!("{}-12-31", year - 1);
            let prior_year_end = self.balance_on(a.account_id, kind, &year_end)?;
            // The latest balance snapshot by 31 December; an older one stands
            // in for the year-end balance only as an estimate.
            let snapshot: Option<String> = self.conn.query_row(
                "SELECT max(as_of) FROM balances WHERE account_id = ?1 AND as_of <= ?2",
                params![a.account_id, year_end],
                |r| r.get(0),
            )?;
            let stale = snapshot
                .as_deref()
                .filter(|d| *d < format!("{}-12-24", year - 1).as_str());
            let figures = entered.get(&a.account_id).cloned().unwrap_or_default();
            let computed = rmd_required(
                owner.birth_year,
                year,
                prior_year_end.unwrap_or(Cents::ZERO),
            )
            .map_err(crate::Error::Invalid)?;
            let (required, required_source) = match figures.required {
                Some(r) => (r, "The custodian's figure, as you entered it".to_owned()),
                None if prior_year_end.is_none()
                    && year - owner.birth_year >= rmd_age(owner.birth_year) =>
                {
                    (
                        Cents::ZERO,
                        format!(
                            "No balance recorded for 31 December {}. Enter the custodian's figure.",
                            year - 1
                        ),
                    )
                }
                None if computed.0 == 0 => (Cents::ZERO, "Not due this year".to_owned()),
                None if stale.is_some() => (
                    computed,
                    format!(
                        "An estimate: no balance recorded for 31 December {}, so this uses the {} balance from {}. Enter the custodian's figure.",
                        year - 1,
                        prior_year_end
                            .map(crate::tax_packet::money)
                            .unwrap_or_default(),
                        stale.unwrap_or_default()
                    ),
                ),
                None => (
                    computed,
                    format!(
                        "{} balance on 31 December {} over the IRS divisor for age {}. Check it against the custodian's figure.",
                        prior_year_end
                            .map(crate::tax_packet::money)
                            .unwrap_or_default(),
                        year - 1,
                        year - owner.birth_year
                    ),
                ),
            };
            let first_year = owner.birth_year + rmd_age(owner.birth_year);
            let credit = |window| {
                distributions
                    .get(&(a.account_id, window))
                    .copied()
                    .unwrap_or_default()
            };
            let seen = credit(Year);
            // The first RMD can be taken up to 1 April of the next year.
            let seen_source = if year == first_year {
                format!(
                    "Money moved out from 1 January {year} to 1 April {}, from transactions categorized as transfers, other than moves to another traditional account",
                    year + 1
                )
            } else {
                "Money moved out of the account this year, from transactions categorized as transfers, other than moves to another traditional account".to_owned()
            };
            // The year after the first, money out by 1 April goes first to
            // what is left of the first RMD.
            let mut carried = 0;
            let mut credited = seen;
            let mut prior_uncertain = false;
            if year == first_year + 1 {
                let before = self
                    .rmd_figures(year - 1)?
                    .remove(&a.account_id)
                    .unwrap_or_default();
                let owed = match before.required {
                    Some(r) => r,
                    None => rmd_required(
                        owner.birth_year,
                        year - 1,
                        self.balance_on(a.account_id, kind, &format!("{}-12-31", year - 2))?
                            .unwrap_or(Cents::ZERO),
                    )
                    .map_err(crate::Error::Invalid)?,
                };
                let early = credit(Early);
                let late = credit(Late);
                let all = credit(PriorAndYear);
                let paid = before
                    .taken
                    .map_or(all.observed - seen.observed, |amount| amount.0);
                let short = (owed.0 - paid).max(0);
                carried = short.min(early.observed);
                // Late, year, and prior-plus-year are nested windows. Their
                // bounds can be reached together by prioritizing the smallest first.
                let annual = |late: i64, year: i64, all: i64| match before.taken {
                    Some(_) => late.max(year - short),
                    None => late.max(year.min(all - owed.0)),
                };
                credited = Credit {
                    min: annual(late.min, seen.min, all.min),
                    observed: seen.observed - carried,
                    max: annual(late.max, seen.max, all.max),
                };
                let (least_paid, most_paid) = if let Some(paid) = before.taken {
                    (
                        paid.0.saturating_add(early.min),
                        paid.0.saturating_add(early.max),
                    )
                } else {
                    let prior_or_early = credit(PriorOrEarly);
                    (prior_or_early.min, prior_or_early.max)
                };
                prior_uncertain = (owed.0 - least_paid).max(0) != (owed.0 - most_paid).max(0);
                if !prior_uncertain && short > carried {
                    notes.push(format!(
                        "{} still has {} left of the first RMD for {}, due by 1 April {year}.",
                        account.name,
                        crate::tax_packet::money(Cents(short - carried)),
                        year - 1
                    ));
                }
            }
            let (taken, taken_source) = match figures.taken {
                Some(t) => (t, "As you entered it".to_owned()),
                None if carried > 0 => (
                    Cents(credited.observed),
                    format!(
                        "{seen_source}, less {} taken by 1 April for the {} RMD",
                        crate::tax_packet::money(Cents(carried)),
                        year - 1
                    ),
                ),
                None => (Cents(credited.observed), seen_source),
            };
            let remaining_at = |amount: i64| Cents((required.0 - amount).max(0));
            let taken_uncertain = figures.taken.is_none() && credited.min != credited.max;
            let remaining_uncertain =
                taken_uncertain && remaining_at(credited.min) != remaining_at(credited.max);
            let remaining = remaining_at(taken.0);
            accounts.push(RmdAccount {
                account_id: a.account_id,
                name: account.name.clone(),
                institution: account.institution.clone(),
                owner: owner.id.clone(),
                prior_year_end,
                required,
                required_source,
                taken,
                taken_source,
                remaining,
                confirmed_taken: (!taken_uncertain).then_some(taken),
                confirmed_remaining: (!remaining_uncertain).then_some(remaining),
                rollover_warning: (taken_uncertain || prior_uncertain).then(|| {
                    "Equal-amount transfers or uncategorized receipts make rollover matches ambiguous for this account. Check the distributions with the custodian.".to_owned()
                }),
                entered: figures,
            });
        }

        let mut people = Vec::new();
        for p in &plan.people {
            let age = year - p.birth_year;
            let start_age = rmd_age(p.birth_year);
            let first_year = p.birth_year + start_age;
            let mine: Vec<&RmdAccount> = accounts.iter().filter(|a| a.owner == p.id).collect();
            let required = Cents(mine.iter().map(|a| a.required.0).sum());
            let taken = Cents(mine.iter().map(|a| a.taken.0).sum());
            let name = household
                .people
                .iter()
                .find(|h| h.id == p.id)
                .map(|h| h.name.clone())
                .unwrap_or_else(|| p.name.clone());
            let (deadline, note) = if age < start_age {
                (
                    None,
                    format!("RMDs start in {first_year}, the year {name} turns {start_age}."),
                )
            } else if year == first_year {
                (
                    Some(format!("{}-04-01", year + 1)),
                    format!(
                        "The first RMD can wait until 1 April {}, but then {} has two RMDs in {}, both taxed that year. Taking it by 31 December {year} spreads the tax.",
                        year + 1,
                        name,
                        year + 1
                    ),
                )
            } else if mine.is_empty() {
                (
                    Some(end.clone()),
                    "No traditional accounts in the plan for this person.".to_owned(),
                )
            } else {
                (Some(end.clone()), "Due by 31 December.".to_owned())
            };
            people.push(RmdPerson {
                id: p.id.clone(),
                name,
                birth_year: p.birth_year,
                age,
                rmd_age: start_age,
                first_year,
                required,
                taken,
                // Account by account: extra taken from one plan doesn't
                // cover another that must pay its own.
                remaining: Cents(mine.iter().map(|a| a.remaining.0).sum()),
                confirmed_taken: mine.iter().map(|a| a.confirmed_taken).sum(),
                confirmed_remaining: mine.iter().map(|a| a.confirmed_remaining).sum(),
                deadline,
                note,
            });
        }
        if household.people.iter().any(|p| p.birth_date.is_none()) {
            notes.push("A birth date is missing under Household, so RMD ages are guesses.".into());
        }
        if accounts.iter().any(|a| a.rollover_warning.is_some()) {
            notes.push("Some accounts have ambiguous rollover matches. Enter the amounts taken from the custodian to confirm the figures.".into());
        }
        if accounts.len() > 1 {
            notes.push("One person's IRA RMDs can be taken from any of that person's IRAs; 401(k) and 403(b) RMDs come from each plan. What's left is counted account by account, so extra taken from one IRA can cover another IRA even where this shows an amount left.".into());
        }
        let unplanned: Vec<String> = self
            .accounts()?
            .into_iter()
            .filter(|a| {
                !a.archived
                    && a.tax_treatment == "traditional"
                    && !plan.accounts.iter().any(|p| p.account_id == a.id)
            })
            .map(|a| a.name)
            .collect();
        if !unplanned.is_empty() {
            notes.push(format!(
                "Not in the plan \"{}\", so not tracked: {}. Add them to the plan to give them an owner.",
                plan.name,
                unplanned.join(", ")
            ));
        }
        Ok(RmdTracker {
            year,
            as_of: today.to_owned(),
            people,
            accounts,
            notes,
        })
    }
}
