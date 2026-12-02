//! Everyday income: the deposits the owner knows are coming (Social
//! Security, pensions, a deferred-compensation payout), each described by
//! its account, payer, amount and usual day, plus interest from the bank
//! accounts the owner picks. Every import places a deposit that fits one,
//! respecting the owner's category choice. Once any stream is set up,
//! these deposits and that interest are the only recurring income
//! the everyday budget counts. Interest and dividends anywhere else are
//! investment returns.

use crate::{
    Error, Result, Vault, check_date, check_month, date_from_days, due_in, import::day_number,
    invalid,
};
use aureum_core::Cents;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque, hash_map::Entry};

/// Version 11: income streams, the deposit each placed, and which bank
/// accounts' interest pays the everyday budget.
pub const SCHEMA: &str = r#"
CREATE TABLE income_streams (
    id          INTEGER PRIMARY KEY,
    name        TEXT NOT NULL,
    account_id  INTEGER REFERENCES accounts(id) ON DELETE SET NULL,
    payer       TEXT NOT NULL DEFAULT '',
    min_cents   INTEGER NOT NULL CHECK (min_cents > 0),
    max_cents   INTEGER NOT NULL,
    day         INTEGER NOT NULL CHECK (day BETWEEN 1 AND 31),
    window_days INTEGER NOT NULL DEFAULT 3 CHECK (window_days BETWEEN 0 AND 15),
    category_id INTEGER REFERENCES categories(id) ON DELETE SET NULL,
    start_month TEXT,
    end_month   TEXT,
    CHECK (max_cents >= min_cents)
);
ALTER TABLE transactions ADD COLUMN income_stream_id INTEGER
    REFERENCES income_streams(id) ON DELETE SET NULL;
ALTER TABLE accounts ADD COLUMN everyday_interest INTEGER NOT NULL DEFAULT 0
    CHECK (everyday_interest IN (0, 1));
"#;

/// Version 12: a deposit the owner counted toward a payment by hand, such
/// as back pay, on top of the month's regular one. Matching keeps it.
pub const EXTRA_SCHEMA: &str = r#"
ALTER TABLE transactions ADD COLUMN income_stream_extra INTEGER NOT NULL DEFAULT 0
    CHECK (income_stream_extra IN (0, 1));
"#;

/// A payment the owner expects regularly.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IncomeStream {
    #[serde(default)]
    pub id: i64,
    pub name: String,
    /// The account it lands in; `None` for any.
    pub account_id: Option<i64>,
    #[serde(default)]
    pub account: Option<String>,
    /// Text the bank description contains, such as "ssa treas"; empty for
    /// any. A deposit with other wording still fits when the amount is
    /// exact and the account and day fit.
    #[serde(default)]
    pub payer: String,
    /// The amount, or the range for one that changes (a payout that rises
    /// each month).
    pub min: Cents,
    pub max: Cents,
    /// The usual day of the month; 31 means the last day.
    pub day: i64,
    /// One scheduled pay date when this payment repeats every 14 days.
    #[serde(default)]
    pub biweekly_anchor: Option<String>,
    /// Days either side of `day` it may arrive.
    #[serde(default = "three")]
    pub window_days: i64,
    pub category_id: Option<i64>,
    #[serde(default)]
    pub category: Option<String>,
    /// First and last months it pays, `YYYY-MM`.
    #[serde(default)]
    pub start_month: Option<String>,
    #[serde(default)]
    pub end_month: Option<String>,
}

fn three() -> i64 {
    3
}

/// One stream in one month.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct StreamMonth {
    pub stream: IncomeStream,
    /// The day it's due this month.
    pub due: String,
    /// `received`, `expected`, `late` or `not_paying` (outside its months).
    pub status: String,
    pub received_date: Option<String>,
    pub received: Option<Cents>,
    /// What the month should bring: the amount received, else the last
    /// one, else the bottom of the range.
    pub expected: Cents,
    /// Months of this year, through `month`, it should have paid in, and
    /// how many of them it has a placed deposit for. A gap means a deposit
    /// that didn't fit and isn't counted as recurring income.
    pub months_due: i64,
    pub months_placed: i64,
    /// Extra deposits counted toward it this month by hand (back pay).
    pub extras: Vec<LooseDeposit>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct InterestAccount {
    pub account_id: i64,
    pub name: String,
    pub everyday_interest: bool,
    /// Interest and dividends it paid in the month.
    pub interest: Cents,
}

/// A deposit in a bank account that no stream placed.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct LooseDeposit {
    pub transaction_id: i64,
    pub date: String,
    pub account: String,
    pub description: String,
    pub amount: Cents,
    pub category: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct EverydayIncome {
    pub month: String,
    pub streams: Vec<StreamMonth>,
    pub accounts: Vec<InterestAccount>,
    /// Interest from the accounts that count.
    pub interest: Cents,
    /// Streams' expected amounts plus that interest.
    pub expected_total: Cents,
    /// Streams received so far plus that interest.
    pub received_total: Cents,
    /// The month's budgets for everyday categories.
    pub everyday_budget: Cents,
    /// Everyday spending so far, as a positive amount.
    pub everyday_spent: Cents,
    /// `expected_total - everyday_budget`.
    pub left_after_budget: Cents,
    /// Deposits of $50 or more in bank accounts that no stream placed,
    /// newest first: where a missed payment would show up.
    pub loose: Vec<LooseDeposit>,
}

/// The scheduled payment nearest a posted deposit.
pub(crate) fn payment_due(date: &str, day: i64, anchor: Option<&str>) -> String {
    match anchor {
        Some(anchor) => {
            let posted = day_number(date);
            date_from_days(posted + (day_number(anchor) - posted + 7).rem_euclid(14) - 7)
        }
        None => crate::categories::nearest_day(date, day),
    }
}

pub(crate) fn biweekly_dates(anchor: &str, from: &str, to: &str) -> impl Iterator<Item = String> {
    let first = day_number(from);
    let offset = (day_number(anchor) - first).rem_euclid(14);
    (first + offset..=day_number(to))
        .step_by(14)
        .map(date_from_days)
}

fn days_between(a: &str, b: &str) -> i64 {
    (day_number(a) - day_number(b)).abs()
}

pub(crate) fn in_months(s: &IncomeStream, month: &str) -> bool {
    s.start_month.as_deref().is_none_or(|m| m <= month)
        && s.end_month.as_deref().is_none_or(|m| m >= month)
}

fn load(conn: &rusqlite::Connection) -> Result<Vec<IncomeStream>> {
    let mut stmt = conn.prepare(
        "SELECT s.id, s.name, s.account_id, a.name, s.payer, s.min_cents, s.max_cents, s.day,
                s.window_days, s.category_id,
                CASE WHEN p.name IS NULL THEN c.name ELSE p.name || ' / ' || c.name END,
                s.start_month, s.end_month, s.biweekly_anchor
         FROM income_streams s
         LEFT JOIN accounts a ON a.id = s.account_id
         LEFT JOIN categories c ON c.id = s.category_id
         LEFT JOIN categories p ON p.id = c.parent_id
         ORDER BY s.max_cents DESC, s.id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(IncomeStream {
            id: r.get(0)?,
            name: r.get(1)?,
            account_id: r.get(2)?,
            account: r.get(3)?,
            payer: r.get(4)?,
            min: Cents(r.get(5)?),
            max: Cents(r.get(6)?),
            day: r.get(7)?,
            window_days: r.get(8)?,
            category_id: r.get(9)?,
            category: r.get(10)?,
            start_month: r.get(11)?,
            end_month: r.get(12)?,
            biweekly_anchor: r.get(13)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Whether the wording fits: any one of the "or"-separated phrases, with
/// spacing and case ignored ("ssa treas or social security").
pub(crate) fn payer_matches(payer: &str, text: &str) -> bool {
    let squash = |s: &str| {
        s.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    let text = squash(text);
    squash(payer)
        .split(" or ")
        .flat_map(|p| p.split('|'))
        .map(str::trim)
        .any(|p| !p.is_empty() && text.contains(p))
}

type Slot = (usize, String);

/// Follow competing deposits until a free stream-month is found. Moving the
/// shortest chain keeps existing matches whenever a free choice is available.
fn place_deposit(deposit: usize, choices: &[Vec<Slot>], placed: &mut [BTreeMap<String, usize>]) {
    let mut queue = VecDeque::from([deposit]);
    let mut parents = HashMap::new();
    while let Some(current) = queue.pop_front() {
        for (stream, month) in &choices[current] {
            if let Some(&other) = placed[*stream].get(month) {
                if let Entry::Vacant(parent) = parents.entry(other) {
                    parent.insert((current, (*stream, month)));
                    queue.push_back(other);
                }
            } else {
                placed[*stream].insert(month.clone(), current);
                let mut moved = current;
                while let Some((previous, (stream, month))) = parents.remove(&moved) {
                    placed[stream].insert(month.clone(), previous);
                    moved = previous;
                }
                return;
            }
        }
    }
}

struct Deposit {
    id: i64,
    account_id: i64,
    date: String,
    amount: i64,
    text: String,
    stream_id: Option<i64>,
    eligible: bool,
}

impl Deposit {
    /// The payment date and wording strength, when this deposit fits.
    fn fits(&self, s: &IncomeStream) -> Option<(String, u8)> {
        if s.account_id.is_some_and(|a| a != self.account_id)
            || !(s.min.0..=s.max.0).contains(&self.amount)
        {
            return None;
        }
        let due = payment_due(&self.date, s.day, s.biweekly_anchor.as_deref());
        if days_between(&due, &self.date) > s.window_days || !in_months(s, &due[..7]) {
            return None;
        }
        let strength = if payer_matches(&s.payer, &self.text) {
            2
        } else if s.payer.trim().is_empty() || s.min == s.max {
            // No wording to check, or an exact amount on its day.
            1
        } else {
            return None;
        };
        Some((due, strength))
    }
}

/// Keeps valid regular payments, revalidates prior links, and places deposits
/// in eligible payment slots. Returns the number newly linked.
pub(crate) fn match_streams(tx: &rusqlite::Connection) -> Result<usize> {
    let streams = load(tx)?;
    if streams.is_empty() {
        return Ok(0);
    }
    // Reserve valid regular links from earlier imports first. A newly imported
    // deposit can move one only when that opens another payment slot; invalid or
    // duplicate prior links are unlinked unless placed into another fitting slot.
    let deposits = tx
        .prepare(
            "SELECT t.id, t.account_id, t.date, t.amount_cents,
                    t.description || ' ' || COALESCE(t.merchant, ''), t.income_stream_id,
                    (a.kind != 'income_stream' AND t.amount_cents > 0 AND t.pending = 0
                     AND NOT EXISTS (SELECT 1 FROM categories c WHERE c.id = t.category_id AND c.kind = 'transfer')) AS eligible
             FROM transactions t JOIN accounts a ON a.id = t.account_id
             WHERE t.income_stream_extra = 0 AND (t.income_stream_id IS NOT NULL OR eligible)
             ORDER BY t.income_stream_id IS NULL, t.date, t.id",
        )?
        .query_map([], |r| {
            Ok(Deposit {
                id: r.get(0)?,
                account_id: r.get(1)?,
                date: r.get(2)?,
                amount: r.get(3)?,
                text: r.get(4)?,
                stream_id: r.get(5)?,
                eligible: r.get(6)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut placed: Vec<BTreeMap<String, usize>> = vec![BTreeMap::new(); streams.len()];
    let mut choices: Vec<Vec<Slot>> = Vec::with_capacity(deposits.len());
    let mut reserved = vec![false; deposits.len()];
    for (index, deposit) in deposits.iter().enumerate() {
        let mut candidates = Vec::new();
        for (stream, s) in streams.iter().enumerate() {
            let Some((due, strength)) = deposit.eligible.then(|| deposit.fits(s)).flatten() else {
                continue;
            };
            if deposit.stream_id == Some(s.id) && !placed[stream].contains_key(&due) {
                placed[stream].insert(due.clone(), index);
                reserved[index] = true;
            }
            let reference = placed[stream].range(..due.clone()).next_back().map_or_else(
                || s.min.0.midpoint(s.max.0),
                |(_, &prior)| deposits[prior].amount,
            );
            let score = (
                Reverse(s.min == s.max),
                Reverse(strength),
                deposit.amount.abs_diff(reference),
                s.max.0 - s.min.0,
            );
            candidates.push((score, (stream, due)));
        }
        candidates.sort_by_key(|(score, _)| *score);
        choices.push(candidates.into_iter().map(|(_, slot)| slot).collect());
        if !reserved[index] && !choices[index].is_empty() {
            place_deposit(index, &choices, &mut placed);
        }
    }
    let kept: HashSet<usize> = placed
        .iter()
        .flat_map(|months| months.values().copied())
        .collect();
    let mut unlink = tx.prepare("UPDATE transactions SET income_stream_id = NULL WHERE id = ?1")?;
    for (index, deposit) in deposits.iter().enumerate() {
        if deposit.stream_id.is_some() && !kept.contains(&index) {
            unlink.execute([deposit.id])?;
        }
    }
    let mut link = tx.prepare(
        "UPDATE transactions SET income_stream_id = ?2,
             category_id = CASE WHEN ?3 IS NOT NULL
                 AND ((category_id IS NULL AND category_by IS NULL)
                      OR category_by IN ('rule', 'merchants', 'suggester', 'income', 'transfer'))
                 THEN ?3 ELSE category_id END,
             category_by = CASE WHEN ?3 IS NOT NULL
                 AND ((category_id IS NULL AND category_by IS NULL)
                      OR category_by IN ('rule', 'merchants', 'suggester', 'income', 'transfer'))
                 THEN 'income' ELSE category_by END
         WHERE id = ?1",
    )?;
    let mut linked = 0;
    for (s, months) in streams.iter().zip(placed) {
        for index in months.into_values() {
            let deposit = &deposits[index];
            if deposit.stream_id != Some(s.id) {
                link.execute(params![deposit.id, s.id, s.category_id])?;
                linked += usize::from(!reserved[index]);
            }
        }
    }
    Ok(linked)
}

/// Drops every link (the deposits keep their category) and matches again,
/// so a payment added or changed can take deposits another one held.
fn rematch(tx: &rusqlite::Connection) -> Result<()> {
    tx.execute(
        "UPDATE transactions SET income_stream_id = NULL
         WHERE income_stream_id IS NOT NULL AND income_stream_extra = 0",
        [],
    )?;
    match_streams(tx)?;
    crate::categories::set_budget_dates(tx)?;
    Ok(())
}

/// Income deposits of $50 or more in bank accounts in the month that meet
/// `filter` (which may use `?3`, the stream), newest first.
fn deposits(
    conn: &rusqlite::Connection,
    filter: &str,
    from: &str,
    to: &str,
    stream: Option<i64>,
) -> Result<Vec<LooseDeposit>> {
    let sql = format!(
        "SELECT t.id, t.date, a.name, t.description, t.amount_cents,
                CASE WHEN p.name IS NULL THEN c.name ELSE p.name || ' / ' || c.name END
         FROM transactions t
         JOIN accounts a ON a.id = t.account_id AND a.kind IN ('checking', 'savings', 'cash')
         LEFT JOIN categories c ON c.id = t.category_id
         LEFT JOIN categories p ON p.id = c.parent_id
         WHERE t.amount_cents >= 5000 AND {filter}
           AND COALESCE(c.kind, 'income') = 'income'
           AND COALESCE(t.budget_date, t.date) BETWEEN ?1 AND ?2
         ORDER BY t.date DESC, t.id DESC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let map = |r: &rusqlite::Row| {
        Ok(LooseDeposit {
            transaction_id: r.get(0)?,
            date: r.get(1)?,
            account: r.get(2)?,
            description: r.get(3)?,
            amount: Cents(r.get(4)?),
            category: r.get(5)?,
        })
    };
    let rows = match stream {
        Some(id) => stmt.query_map(params![from, to, id], map)?,
        None => stmt.query_map(params![from, to], map)?,
    };
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The day of the month that best fits these dates: the one whose nearest
/// occurrence is furthest from none of them.
pub(crate) fn usual_day(dates: &[&str]) -> i64 {
    (1..=31)
        .min_by_key(|day| {
            dates
                .iter()
                .map(|d| days_between(&crate::categories::nearest_day(d, *day), d))
                .max()
                .unwrap_or(0)
        })
        .unwrap_or(1)
}

pub(crate) fn write_stream(conn: &rusqlite::Connection, s: &IncomeStream) -> Result<i64> {
    if s.name.trim().is_empty() {
        return invalid("Give the payment a name.");
    }
    if s.min.0 <= 0 || s.max.0 < s.min.0 {
        return invalid("The amount must be positive, and the top of a range at least its bottom.");
    }
    if !(1..=31).contains(&s.day) {
        return invalid("The day is 1 to 31.");
    }
    if !(0..=15).contains(&s.window_days) {
        return invalid("It may arrive 0 to 15 days either side of its day.");
    }
    if let Some(anchor) = &s.biweekly_anchor {
        check_date(anchor)?;
        if s.window_days >= 7 {
            return invalid("Choose at most 6 days either side for a biweekly payment.");
        }
    }
    for m in [&s.start_month, &s.end_month].into_iter().flatten() {
        check_month(m)?;
    }
    let id = if s.id == 0 {
        conn.execute(
            "INSERT INTO income_streams (name, account_id, payer, min_cents, max_cents, day,
                     window_days, category_id, start_month, end_month, biweekly_anchor)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                s.name.trim(),
                s.account_id,
                s.payer.trim(),
                s.min.0,
                s.max.0,
                s.day,
                s.window_days,
                s.category_id,
                s.start_month,
                s.end_month,
                s.biweekly_anchor
            ],
        )?;
        conn.last_insert_rowid()
    } else {
        let n = conn.execute(
            "UPDATE income_streams SET name = ?2, account_id = ?3, payer = ?4, min_cents = ?5,
                     max_cents = ?6, day = ?7, window_days = ?8, category_id = ?9,
                     start_month = ?10, end_month = ?11, biweekly_anchor = ?12
                 WHERE id = ?1",
            params![
                s.id,
                s.name.trim(),
                s.account_id,
                s.payer.trim(),
                s.min.0,
                s.max.0,
                s.day,
                s.window_days,
                s.category_id,
                s.start_month,
                s.end_month,
                s.biweekly_anchor
            ],
        )?;
        if n == 0 {
            return Err(Error::Missing("That payment"));
        }
        s.id
    };
    Ok(id)
}

impl Vault {
    pub fn income_streams(&self) -> Result<Vec<IncomeStream>> {
        load(&self.conn)
    }

    /// Adds or updates a stream and places the deposits that fit it.
    pub fn save_income_stream(&mut self, s: IncomeStream) -> Result<i64> {
        let tx = self.tx()?;
        let id = write_stream(&tx, &s)?;
        rematch(&tx)?;
        tx.commit()?;
        Ok(id)
    }

    pub fn delete_income_stream(&mut self, id: i64) -> Result<()> {
        let tx = self.tx()?;
        tx.execute(
            "UPDATE transactions SET income_stream_id = NULL, income_stream_extra = 0
             WHERE income_stream_id = ?1",
            [id],
        )?;
        tx.execute("DELETE FROM income_streams WHERE id = ?1", [id])?;
        crate::categories::set_budget_dates(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Revalidates payments and places matching deposits; returns how
    /// many deposits are placed.
    pub fn match_income_streams(&mut self) -> Result<usize> {
        let tx = self.tx()?;
        match_streams(&tx)?;
        crate::categories::set_budget_dates(&tx)?;
        let n: i64 = tx.query_row(
            "SELECT count(*) FROM transactions WHERE income_stream_id IS NOT NULL",
            [],
            |r| r.get(0),
        )?;
        tx.commit()?;
        Ok(n as usize)
    }

    /// Counts a deposit toward a payment by hand, on top of the month's
    /// regular one (back pay), or with `None` stops counting it. It takes the
    /// payment's category unless the owner chose one.
    pub fn count_toward_income_stream(
        &mut self,
        transaction_id: i64,
        stream_id: Option<i64>,
    ) -> Result<()> {
        let tx = self.tx()?;
        let n = match stream_id {
            Some(id) => tx.execute(
                "UPDATE transactions SET income_stream_id = s.id, income_stream_extra = 1,
                     category_id = CASE WHEN s.category_id IS NOT NULL
                         AND ((transactions.category_id IS NULL AND category_by IS NULL)
                              OR category_by IN ('rule', 'merchants', 'suggester', 'income', 'transfer'))
                         THEN s.category_id ELSE transactions.category_id END,
                     category_by = CASE WHEN s.category_id IS NOT NULL
                         AND ((transactions.category_id IS NULL AND category_by IS NULL)
                              OR category_by IN ('rule', 'merchants', 'suggester', 'income', 'transfer'))
                         THEN 'income' ELSE category_by END
                 FROM income_streams s
                 WHERE transactions.id = ?1 AND s.id = ?2 AND transactions.amount_cents > 0",
                params![transaction_id, id],
            )?,
            None => tx.execute(
                "UPDATE transactions SET income_stream_id = NULL, income_stream_extra = 0 WHERE id = ?1",
                [transaction_id],
            )?,
        };
        if n == 0 {
            return invalid("That deposit or payment no longer exists.");
        }
        rematch(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Whether interest in this bank account pays the everyday budget.
    pub fn set_everyday_interest(&mut self, account_id: i64, everyday: bool) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE accounts SET everyday_interest = ?2 WHERE id = ?1",
            params![account_id, everyday],
        )?;
        if n == 0 {
            return Err(Error::Missing("That account"));
        }
        Ok(())
    }

    /// Streams suggested from the last seven months of bank deposits: the
    /// same payer and account at least three times about a month apart,
    /// either the same amount each time or one that rises a little. None is
    /// saved; the owner adds the ones that are right.
    pub fn draft_income_streams(&self) -> Result<Vec<IncomeStream>> {
        let existing = load(&self.conn)?;
        type Deposit = (
            i64,
            String,
            String,
            String,
            i64,
            Option<i64>,
            Option<String>,
        );
        let rows: Vec<Deposit> = self
            .conn
            .prepare(
                "SELECT t.account_id, a.name, t.date, t.description, t.amount_cents, t.category_id,
                        CASE WHEN p.name IS NULL THEN c.name ELSE p.name || ' / ' || c.name END
                 FROM transactions t
                 JOIN accounts a ON a.id = t.account_id AND a.kind IN ('checking', 'savings', 'cash')
                 LEFT JOIN categories c ON c.id = t.category_id
                 LEFT JOIN categories p ON p.id = c.parent_id
                 WHERE t.amount_cents >= 10000 AND t.pending = 0
                   AND t.date > date('now', '-215 days')
                   AND COALESCE(c.kind, 'income') = 'income'
                 ORDER BY t.date",
            )?
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        type Row = (String, i64, Option<i64>, Option<String>);
        let mut groups: BTreeMap<(i64, String), (String, Vec<Row>)> = BTreeMap::new();
        for (account_id, account, date, description, amount, category_id, category) in rows {
            let key = crate::review::merchant_key(&description);
            groups
                .entry((account_id, key))
                .or_insert_with(|| (account, Vec::new()))
                .1
                .push((date, amount, category_id, category));
        }
        // At least three dates, each 20 or more days after the one before.
        let monthly = |dates: &[&str]| {
            let mut count = 0;
            let mut last: Option<&str> = None;
            for d in dates {
                if last.is_none_or(|l| days_between(d, l) >= 20) {
                    count += 1;
                    last = Some(d);
                }
            }
            count >= 3
        };
        let mut out = Vec::new();
        for ((account_id, payer), (account, rows)) in groups {
            let mut used = vec![false; rows.len()];
            let mut runs: Vec<Vec<usize>> = Vec::new();
            // The same amount each time.
            let mut by_amount: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
            for (i, r) in rows.iter().enumerate() {
                by_amount.entry(r.1).or_default().push(i);
            }
            for idx in by_amount.into_values() {
                let dates: Vec<&str> = idx.iter().map(|&i| rows[i].0.as_str()).collect();
                if monthly(&dates) {
                    idx.iter().for_each(|&i| used[i] = true);
                    runs.push(idx);
                }
            }
            // A chain that moves at most 3% a month.
            for head in 0..rows.len() {
                if used[head] {
                    continue;
                }
                let mut chain = vec![head];
                for i in head + 1..rows.len() {
                    let last = &rows[chain[chain.len() - 1]];
                    let ratio = rows[i].1 as f64 / last.1 as f64;
                    let gap = days_between(&rows[i].0, &last.0);
                    if !used[i] && (0.97..=1.03).contains(&ratio) && (20..=40).contains(&gap) {
                        chain.push(i);
                    }
                }
                let dates: Vec<&str> = chain.iter().map(|&i| rows[i].0.as_str()).collect();
                if monthly(&dates) {
                    chain.iter().for_each(|&i| used[i] = true);
                    runs.push(chain);
                }
            }
            for run in runs {
                let amounts: Vec<i64> = run.iter().map(|&i| rows[i].1).collect();
                let (lo, hi) = (
                    *amounts.iter().min().unwrap_or(&0),
                    *amounts.iter().max().unwrap_or(&0),
                );
                let (min, max) = if lo == hi {
                    (lo, hi)
                } else {
                    (lo * 97 / 100, hi * 115 / 100)
                };
                if existing.iter().any(|s| {
                    s.account_id.is_none_or(|a| a == account_id) && s.min.0 <= max && s.max.0 >= min
                }) {
                    continue;
                }
                let dates: Vec<&str> = run.iter().map(|&i| rows[i].0.as_str()).collect();
                let newest = run[run.len() - 1];
                let (category_id, category) = run
                    .iter()
                    .rev()
                    .find_map(|&i| rows[i].2.map(|c| (Some(c), rows[i].3.clone())))
                    .unwrap_or((None, None));
                out.push(IncomeStream {
                    id: 0,
                    name: format!("{payer} {}", Cents(rows[newest].1)),
                    account_id: Some(account_id),
                    account: Some(account.clone()),
                    payer: payer.clone(),
                    min: Cents(min),
                    max: Cents(max),
                    day: usual_day(&dates),
                    biweekly_anchor: None,
                    window_days: 3,
                    category_id,
                    category,
                    start_month: None,
                    end_month: None,
                });
            }
        }
        out.sort_by_key(|s| std::cmp::Reverse(s.max.0));
        Ok(out)
    }

    /// The month's everyday income against its everyday budget, `today`
    /// deciding what is late.
    pub fn everyday_income(&self, month: &str, today: &str) -> Result<EverydayIncome> {
        check_month(month)?;
        let (from, to) = (format!("{month}-01"), crate::month_end(month));
        let mut streams = Vec::new();
        for s in load(&self.conn)? {
            let anchor = s.biweekly_anchor.as_deref();
            let limit = if anchor.is_some() { -1 } else { 1 };
            let receipts: Vec<(String, i64)> = self
                .conn
                .prepare(
                    "SELECT date, amount_cents FROM transactions
                 WHERE income_stream_id = ?1 AND income_stream_extra = 0
                   AND COALESCE(budget_date, date) BETWEEN ?2 AND ?3
                 ORDER BY date DESC, id DESC LIMIT ?4",
                )?
                .query_map(params![s.id, from, to, limit], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?
                .collect::<rusqlite::Result<_>>()?;
            let received_date = receipts.first().map(|(date, _)| date.clone());
            let received = receipts
                .iter()
                .try_fold(0_i64, |total, (_, amount)| total.checked_add(*amount))
                .ok_or_else(|| Error::Invalid("Received income is too large.".into()))?;
            let last: Option<i64> = self
                .conn
                .query_row(
                    "SELECT amount_cents FROM transactions
                     WHERE income_stream_id = ?1 AND income_stream_extra = 0
                     ORDER BY date DESC LIMIT 1",
                    [s.id],
                    |r| r.get(0),
                )
                .optional()?;
            let due_dates = anchor.map_or_else(
                || vec![due_in(month, s.day)],
                |anchor| biweekly_dates(anchor, &from, &to).collect(),
            );
            let scheduled_receipts: HashSet<String> = receipts
                .iter()
                .map(|(posted, _)| {
                    if anchor.is_some() {
                        payment_due(posted, s.day, anchor)
                    } else {
                        due_dates[0].clone()
                    }
                })
                .collect();
            let mut unpaid = due_dates
                .iter()
                .filter(|date| !scheduled_receipts.contains(*date));
            let next_unpaid = unpaid.next();
            let due = next_unpaid
                .or(due_dates.last())
                .expect("every month has a payment date")
                .clone();
            let missing = if in_months(&s, month) {
                unpaid.count() + usize::from(next_unpaid.is_some())
            } else {
                0
            };
            let late_after = day_number(&due) + s.window_days + 2;
            let status = match (missing, receipts.is_empty()) {
                (0, true) => "not_paying",
                (0, false) => "received",
                _ if day_number(today) > late_after => "late",
                _ => "expected",
            };
            let usual = last
                .filter(|a| (s.min.0..=s.max.0).contains(a))
                .unwrap_or(s.min.0);
            let expected = usual
                .checked_mul(missing as i64)
                .and_then(|amount| received.checked_add(amount))
                .ok_or_else(|| Error::Invalid("Expected income is too large.".into()))?;
            let mut months_due = 0;
            let mut months_placed = 0;
            let mut m = format!("{}-01", &month[..4]);
            while m.as_str() <= month {
                if in_months(&s, &m) {
                    months_due += 1;
                    let placed: bool = self.conn.query_row(
                        "SELECT EXISTS (SELECT 1 FROM transactions WHERE income_stream_id = ?1
                             AND income_stream_extra = 0
                             AND COALESCE(budget_date, date) BETWEEN ?2 AND ?3)",
                        params![s.id, format!("{m}-01"), crate::month_end(&m)],
                        |r| r.get(0),
                    )?;
                    months_placed += i64::from(placed);
                }
                m = crate::next_month(&m);
            }
            let extras = deposits(
                &self.conn,
                "t.income_stream_id = ?3 AND t.income_stream_extra = 1",
                &from,
                &to,
                Some(s.id),
            )?;
            let extra: i64 = extras.iter().map(|d| d.amount.0).sum();
            streams.push(StreamMonth {
                extras,
                months_due,
                months_placed,
                due,
                status: status.into(),
                received_date,
                received: (!receipts.is_empty() || extra > 0).then_some(Cents(received + extra)),
                expected: Cents(expected + extra),
                stream: s,
            });
        }
        let accounts: Vec<InterestAccount> = self
            .conn
            .prepare(
                "SELECT a.id, a.name, a.everyday_interest,
                        COALESCE((SELECT sum(l.amount_cents) FROM bank_ledger l
                                  JOIN categories c ON c.id = l.category_id AND c.kind = 'income'
                                  JOIN transactions t ON t.id = l.transaction_id AND t.income_stream_id IS NULL
                                  LEFT JOIN categories p ON p.id = c.parent_id
                                  WHERE l.account_id = a.id AND l.date BETWEEN ?1 AND ?2
                                    AND (lower(COALESCE(p.name, '') || ' ' || c.name) LIKE '%interest%'
                                      OR lower(COALESCE(p.name, '') || ' ' || c.name) LIKE '%dividend%')), 0)
                 FROM accounts a
                 WHERE a.archived = 0 AND a.kind IN ('checking', 'savings', 'cash')
                 ORDER BY a.name",
            )?
            .query_map(params![from, to], |r| {
                Ok(InterestAccount {
                    account_id: r.get(0)?,
                    name: r.get(1)?,
                    everyday_interest: r.get(2)?,
                    interest: Cents(r.get(3)?),
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        let interest: i64 = accounts
            .iter()
            .filter(|a| a.everyday_interest)
            .map(|a| a.interest.0)
            .sum();
        let everyday_budget: i64 = self.conn.query_row(
            "SELECT COALESCE(sum(b.amount_cents), 0) FROM budgets b
             JOIN categories c ON c.id = b.category_id AND c.kind = 'expense'
             LEFT JOIN categories p ON p.id = c.parent_id
             WHERE b.month = ?1 AND COALESCE(c.tier, p.tier, 'everyday') = 'everyday'",
            [month],
            |r| r.get(0),
        )?;
        let everyday_spent: i64 = self.conn.query_row(
            "SELECT COALESCE(-sum(l.amount_cents), 0)
             FROM (SELECT transaction_id, date, category_id, amount_cents FROM bank_ledger
                   UNION ALL
                   SELECT transaction_id, date, category_id, amount_cents FROM virtual_ledger) l
             JOIN categories c ON c.id = l.category_id AND c.kind = 'expense'
             LEFT JOIN categories p ON p.id = c.parent_id
             LEFT JOIN transactions t ON t.id = l.transaction_id
             WHERE l.date BETWEEN ?1 AND ?2
               AND COALESCE(t.big_ticket, CASE COALESCE(c.tier, p.tier) WHEN 'big_ticket' THEN 1 ELSE 0 END) = 0",
            params![from, to],
            |r| r.get(0),
        )?;
        let loose = deposits(&self.conn, "t.income_stream_id IS NULL", &from, &to, None)?;
        let investment_accounts: HashSet<i64> = self
            .conn
            .prepare("SELECT id FROM accounts WHERE kind IN ('brokerage', 'retirement')")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let cash_streams = streams.iter().filter(|s| {
            s.stream
                .account_id
                .is_none_or(|id| !investment_accounts.contains(&id))
        });
        let expected: i64 = cash_streams.clone().map(|s| s.expected.0).sum();
        let received: i64 = cash_streams.filter_map(|s| s.received).map(|c| c.0).sum();
        Ok(EverydayIncome {
            month: month.to_owned(),
            streams,
            accounts,
            interest: Cents(interest),
            expected_total: Cents(expected + interest),
            received_total: Cents(received + interest),
            everyday_budget: Cents(everyday_budget),
            everyday_spent: Cents(everyday_spent),
            left_after_budget: Cents(expected + interest - everyday_budget),
            loose,
        })
    }
}
