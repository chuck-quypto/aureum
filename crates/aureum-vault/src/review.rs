//! The review queue: uncategorized transactions grouped by merchant so one
//! pick categorizes a whole group, plus transfer matching, starter rules and
//! the merchant list used to draft rules.

use crate::{Error, Result, Rule, Vault, categories, invalid};
use aureum_core::Cents;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Uncategorized transactions that share a merchant, an account and an
/// amount, so a group only holds charges that are plainly the same thing.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ReviewGroup {
    /// `merchant` when the bank sent a merchant name, else `description`.
    pub field: String,
    /// Lowercase text every transaction in the group contains in `field`;
    /// "Always" saves it as a rule pattern.
    pub key: String,
    pub account_id: i64,
    pub account: String,
    /// The amount every transaction in the group shares.
    pub amount: Cents,
    /// The transactions in the group, which a pick categorizes.
    pub ids: Vec<i64>,
    pub count: i64,
    /// Signed sum: negative for money out.
    pub total: Cents,
    /// Sum of absolute amounts, which orders the queue.
    pub size: Cents,
    pub first_date: String,
    pub last_date: String,
    /// Up to three distinct descriptions.
    pub samples: Vec<String>,
    /// What a suggester proposed for this merchant, if anything.
    pub suggestion: Option<GroupSuggestion>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct GroupSuggestion {
    pub category_id: i64,
    pub category: String,
    /// 0 to 100.
    pub confidence: i64,
    pub suggester: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ReviewQueue {
    pub groups: Vec<ReviewGroup>,
    pub uncategorized_count: i64,
    /// Absolute dollars uncategorized and in total, for "x% categorized".
    pub uncategorized_size: Cents,
    pub total_size: Cents,
    /// Share of `total_size` that is categorized, such as "87.3".
    pub categorized_percent: String,
    /// Starter rules not yet added.
    pub starter_rules_available: usize,
    /// Uncategorized transactions Aureum's merchant list would place.
    pub merchant_list_available: usize,
    /// Merchants on the bundled list.
    pub merchant_list_size: usize,
    /// Merchants of money out that no suggester has been asked about.
    pub merchants_to_suggest: usize,
}

/// A transaction the bundled merchant list placed.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ListMatch {
    pub transaction_id: i64,
    pub category_id: i64,
    pub merchant: &'static str,
}

/// One line of the merchant list: no amounts, accounts or long numbers.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct MerchantName {
    pub field: String,
    pub key: String,
    pub count: i64,
    pub samples: Vec<String>,
}

/// A drafted rule naming its category by path, such as "Food / Groceries".
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RuleSuggestion {
    pub field: String,
    pub pattern: String,
    pub category: String,
    #[serde(default)]
    pub merchant: Option<String>,
    /// Who drafted it: `claude` (the default) or `empower`.
    #[serde(default)]
    pub origin: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CheckedSuggestion {
    pub suggestion: RuleSuggestion,
    /// None when the category path does not exist.
    pub category_id: Option<i64>,
    /// Uncategorized transactions it would categorize.
    pub matches: i64,
    pub size: Cents,
    /// Set when the suggestion cannot be used.
    pub problem: Option<String>,
}

/// What an Empower download added: its categories as hints on the same
/// transactions, and one drafted rule per Empower category to review.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct EmpowerHints {
    pub rows: i64,
    /// Rows matched to an Aureum transaction (same amount, dates within 3 days).
    pub matched: i64,
    /// Rows dated inside Aureum's history that matched nothing.
    pub unmatched_in_range: i64,
    pub suggestions: Vec<CheckedSuggestion>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TransferMatch {
    pub out_id: i64,
    pub in_id: i64,
    pub date: String,
    pub amount: Cents,
    pub out_account: String,
    pub in_account: String,
    pub category_id: i64,
    /// The deposit's category: income when the money is a payout from an
    /// income-stream account (deferred compensation or a pension).
    pub in_category_id: i64,
}

/// Priority of starter rules, behind rules the owner adds (100).
const STARTER_PRIORITY: i64 = 1000;
/// Priority of reviewed suggestions and "Always" rules.
pub const OWNER_PRIORITY: i64 = 100;
/// The two halves of a transfer may post this many days apart.
const TRANSFER_DAYS: i64 = 4;

/// Common merchants and phrases: (description contains, category path).
const STARTER_RULES: &[(&str, &str)] = &[
    // Transfers
    ("payment thank you", "Transfers / Credit card payment"),
    ("autopay payment", "Transfers / Credit card payment"),
    ("online payment thank", "Transfers / Credit card payment"),
    ("crd epay", "Transfers / Credit card payment"),
    ("applecard gsbank", "Transfers / Credit card payment"),
    ("online transfer", "Transfers / Between accounts"),
    ("internet transfer", "Transfers / Between accounts"),
    // Income
    ("ssa treas", "Income / Other income"),
    ("soc sec", "Income / Other income"),
    ("interest paid", "Income / Interest and dividends"),
    ("interest payment", "Income / Interest and dividends"),
    ("dividend", "Income / Interest and dividends"),
    // Groceries
    ("whole foods", "Food / Groceries"),
    ("trader joe", "Food / Groceries"),
    ("harris teeter", "Food / Groceries"),
    ("kroger", "Food / Groceries"),
    ("safeway", "Food / Groceries"),
    ("giant food", "Food / Groceries"),
    ("food lion", "Food / Groceries"),
    ("wegmans", "Food / Groceries"),
    ("publix", "Food / Groceries"),
    ("aldi", "Food / Groceries"),
    ("lidl", "Food / Groceries"),
    ("sprouts", "Food / Groceries"),
    ("fresh market", "Food / Groceries"),
    ("costco", "Food / Groceries"),
    ("sams club", "Food / Groceries"),
    ("instacart", "Food / Groceries"),
    // Restaurants and coffee
    ("starbucks", "Food / Coffee"),
    ("dunkin", "Food / Coffee"),
    ("panera", "Food / Restaurants"),
    ("chick-fil-a", "Food / Restaurants"),
    ("mcdonald", "Food / Restaurants"),
    ("chipotle", "Food / Restaurants"),
    ("doordash", "Food / Restaurants"),
    ("grubhub", "Food / Restaurants"),
    ("uber eats", "Food / Restaurants"),
    ("ubereats", "Food / Restaurants"),
    // Fuel and transport
    ("shell oil", "Transportation / Fuel"),
    ("exxon", "Transportation / Fuel"),
    ("chevron", "Transportation / Fuel"),
    ("sunoco", "Transportation / Fuel"),
    ("wawa", "Transportation / Fuel"),
    ("sheetz", "Transportation / Fuel"),
    ("7-eleven", "Transportation / Fuel"),
    ("bp#", "Transportation / Fuel"),
    ("valero", "Transportation / Fuel"),
    ("e-zpass", "Transportation / Parking and tolls"),
    ("ezpass", "Transportation / Parking and tolls"),
    ("parkmobile", "Transportation / Parking and tolls"),
    ("jiffy lube", "Transportation / Car maintenance"),
    // Utilities
    ("dominion energy", "Utilities / Electric and gas"),
    ("dominion va power", "Utilities / Electric and gas"),
    ("columbia gas", "Utilities / Electric and gas"),
    ("washington gas", "Utilities / Electric and gas"),
    ("water", "Utilities / Water"),
    ("comcast", "Utilities / Internet and phone"),
    ("xfinity", "Utilities / Internet and phone"),
    ("verizon", "Utilities / Internet and phone"),
    ("at&t", "Utilities / Internet and phone"),
    ("t-mobile", "Utilities / Internet and phone"),
    ("cox comm", "Utilities / Internet and phone"),
    // Subscriptions
    ("netflix", "Entertainment / Subscriptions"),
    ("spotify", "Entertainment / Subscriptions"),
    ("hulu", "Entertainment / Subscriptions"),
    ("disney plus", "Entertainment / Subscriptions"),
    ("disneyplus", "Entertainment / Subscriptions"),
    ("hbo max", "Entertainment / Subscriptions"),
    ("youtube premium", "Entertainment / Subscriptions"),
    ("apple.com/bill", "Entertainment / Subscriptions"),
    ("audible", "Entertainment / Subscriptions"),
    ("siriusxm", "Entertainment / Subscriptions"),
    ("amazon prime", "Entertainment / Subscriptions"),
    // Health
    ("cvs", "Health / Pharmacy"),
    ("walgreens", "Health / Pharmacy"),
    ("rite aid", "Health / Pharmacy"),
    ("medicare", "Health / Health insurance"),
    // Shopping
    ("amazon", "Shopping / General merchandise"),
    ("amzn", "Shopping / General merchandise"),
    ("target", "Shopping / General merchandise"),
    ("walmart", "Shopping / General merchandise"),
    ("home depot", "Shopping / Home goods"),
    ("lowe's", "Shopping / Home goods"),
    ("lowes", "Shopping / Home goods"),
    ("bed bath", "Shopping / Home goods"),
    // Fees and taxes
    ("irs usataxpymt", "Taxes"),
    ("va dept taxation", "Taxes"),
    ("foreign transaction fee", "Fees and charges"),
    ("late fee", "Fees and charges"),
];

/// Empower's standard categories and the Aureum category each suggests.
const EMPOWER_CATEGORIES: &[(&str, &str)] = &[
    ("automotive", "Transportation / Car maintenance"),
    ("cable/satellite", "Utilities / Internet and phone"),
    ("charitable giving", "Gifts and donations"),
    ("clothing/shoes", "Shopping / Clothing"),
    ("credit card payments", "Transfers / Credit card payment"),
    ("dues & subscriptions", "Entertainment / Subscriptions"),
    ("education", "Education"),
    ("electronics", "Shopping / General merchandise"),
    ("entertainment", "Entertainment / Events"),
    ("gasoline/fuel", "Transportation / Fuel"),
    ("general merchandise", "Shopping / General merchandise"),
    ("gifts", "Gifts and donations"),
    ("groceries", "Food / Groceries"),
    ("healthcare/medical", "Health / Medical"),
    ("hobbies", "Entertainment / Hobbies"),
    ("home improvement", "Housing / Maintenance"),
    ("home maintenance", "Housing / Maintenance"),
    ("home/yard maintenance", "Housing / Maintenance"),
    ("insurance", "Insurance"),
    ("mortgages", "Housing / Mortgage or rent"),
    ("rent", "Housing / Mortgage or rent"),
    ("online services", "Entertainment / Subscriptions"),
    ("personal care", "Personal care"),
    ("restaurants", "Food / Restaurants"),
    ("service charges/fees", "Fees and charges"),
    ("taxes", "Taxes"),
    ("telephone", "Utilities / Internet and phone"),
    ("transfers", "Transfers / Between accounts"),
    ("savings", "Transfers / Between accounts"),
    (
        "retirement contributions",
        "Transfers / Investment contribution",
    ),
    ("travel", "Travel"),
    ("utilities", "Utilities / Electric and gas"),
    ("other bills", "Other expenses"),
    ("other expenses", "Other expenses"),
    ("interest", "Income / Interest and dividends"),
    ("dividends received", "Income / Interest and dividends"),
    ("investment income", "Income / Interest and dividends"),
    ("paychecks/salary", "Income / Paycheck"),
    ("retirement income", "Income / Other income"),
    ("other income", "Income / Other income"),
    ("deposits", "Income / Other income"),
    ("refunds/adjustments", "Income / Refunds"),
    ("refunds & reimbursements", "Income / Refunds"),
    ("rewards", "Income / Refunds"),
    ("advisory fee", "Fees and charges"),
    ("securities trades", "Transfers / Between accounts"),
    ("postage & shipping", "Other expenses"),
    ("office supplies", "Shopping / General merchandise"),
    ("expense reimbursement", "Income / Refunds"),
];

/// Leading phrases banks put before the merchant.
const PREFIXES: &[&str] = &[
    "purchase authorized on",
    "recurring payment authorized on",
    "debit card purchase",
    "debit card",
    "pos purchase",
    "pos debit",
    "pos",
    "checkcard",
    "check card",
    "visa purchase",
    "ach debit",
    "ach credit",
    "ach",
    "sq *",
    "sq*",
    "tst* ",
    "tst*",
    "paypal *",
    "pp*",
    "py *",
    "sp ",
    "dd *",
    "in *",
];

/// The merchant part of a bank description, lowercased: known prefixes and
/// leading dates are dropped, and the name ends at the first word holding a
/// digit, `#` or `*`. The result is always a substring of the lowercased
/// description, so it works as a "contains" rule pattern.
pub fn merchant_key(description: &str) -> String {
    let lower = description.to_lowercase();
    let mut start = 0;
    // Strip prefixes and leading tokens with digits (dates, card numbers).
    loop {
        let rest = &lower[start..];
        let trimmed = rest.trim_start();
        start += rest.len() - trimmed.len();
        if let Some(p) = PREFIXES.iter().find(|p| {
            trimmed.starts_with(*p)
                && (p.ends_with(['*', ' '])
                    || trimmed[p.len()..].starts_with([' ', '*'])
                    || trimmed.len() == p.len())
        }) {
            start += p.len();
            continue;
        }
        let token_len = trimmed.find(' ').unwrap_or(trimmed.len());
        let token = &trimmed[..token_len];
        let head = token.split('*').next().unwrap_or("");
        if !head.is_empty() && head.chars().any(|c| c.is_ascii_digit() || c == '#') {
            start += token_len;
            continue;
        }
        if let Some(stripped) = token.strip_prefix('*') {
            start += token.len() - stripped.len();
            continue;
        }
        break;
    }
    let mut end = start;
    let mut words = 0;
    let mut pos = start;
    while pos < lower.len() && words < 4 {
        let rest = &lower[pos..];
        let skip = rest.len() - rest.trim_start().len();
        let word_start = pos + skip;
        if word_start >= lower.len() {
            break;
        }
        let word_len = lower[word_start..]
            .find(' ')
            .unwrap_or(lower.len() - word_start);
        let word = &lower[word_start..word_start + word_len];
        if let Some(star) = word.find('*') {
            if star > 0 && !word[..star].chars().any(|c| c.is_ascii_digit()) {
                end = word_start + star;
            }
            break;
        }
        if word.chars().any(|c| c.is_ascii_digit() || c == '#') {
            break;
        }
        end = word_start + word_len;
        words += 1;
        pos = end;
    }
    let key = lower[start..end].trim_end_matches([',', '-', ':', '/', '.', ' ']);
    let key = key.trim();
    if key.chars().count() < 3 {
        lower.trim().to_owned()
    } else {
        key.to_owned()
    }
}

/// Replaces runs of four or more digits, which may be account or card numbers.
pub fn mask_numbers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run = String::new();
    for c in text.chars().chain(std::iter::once('\0')) {
        if c.is_ascii_digit() {
            run.push(c);
            continue;
        }
        if run.len() >= 4 {
            out.push_str("####");
        } else {
            out.push_str(&run);
        }
        run.clear();
        if c != '\0' {
            out.push(c);
        }
    }
    out
}

pub(crate) fn group_of(description: &str, merchant: Option<&str>) -> (&'static str, String) {
    match merchant.map(str::trim).filter(|m| !m.is_empty()) {
        Some(m) => ("merchant", m.to_lowercase()),
        None => ("description", merchant_key(description)),
    }
}

pub(crate) struct Uncategorized {
    pub id: i64,
    pub account_id: i64,
    pub account: String,
    pub date: String,
    pub amount: i64,
    pub description: String,
    pub merchant: Option<String>,
    pub source_category: Option<String>,
}

/// Transactions with no category (and no split) that the owner has not
/// deliberately left uncategorized.
pub(crate) fn uncategorized(conn: &rusqlite::Connection) -> Result<Vec<Uncategorized>> {
    let mut stmt = conn.prepare(
        "SELECT t.id, t.date, t.amount_cents, t.description, t.merchant, t.source_category,
                t.account_id, a.name
         FROM transactions t JOIN accounts a ON a.id = t.account_id
         WHERE category_id IS NULL AND (category_by IS NULL OR category_by = 'rule')
           AND NOT EXISTS (SELECT 1 FROM splits s WHERE s.transaction_id = t.id)
         ORDER BY t.date, t.id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Uncategorized {
            id: r.get(0)?,
            account_id: r.get(6)?,
            account: r.get(7)?,
            date: r.get(1)?,
            amount: r.get(2)?,
            description: r.get(3)?,
            merchant: r.get(4)?,
            source_category: r.get(5)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn group_rows(rows: &[Uncategorized]) -> Vec<ReviewGroup> {
    let mut groups: BTreeMap<(&'static str, String, i64, i64), ReviewGroup> = BTreeMap::new();
    for row in rows {
        let (field, key) = group_of(&row.description, row.merchant.as_deref());
        let g = groups
            .entry((field, key.clone(), row.account_id, row.amount))
            .or_insert_with(|| ReviewGroup {
                field: field.to_owned(),
                key,
                account_id: row.account_id,
                account: row.account.clone(),
                amount: Cents(row.amount),
                ids: Vec::new(),
                count: 0,
                total: Cents::ZERO,
                size: Cents::ZERO,
                first_date: row.date.clone(),
                last_date: row.date.clone(),
                samples: Vec::new(),
                suggestion: None,
            });
        g.count += 1;
        g.ids.push(row.id);
        g.total += Cents(row.amount);
        g.size += Cents(row.amount.abs());
        g.last_date = row.date.clone();
        if g.samples.len() < 3 && !g.samples.contains(&row.description) {
            g.samples.push(row.description.clone());
        }
    }
    let mut out: Vec<ReviewGroup> = groups.into_values().collect();
    out.sort_by(|a, b| b.size.0.cmp(&a.size.0).then(a.key.cmp(&b.key)));
    out
}

pub(crate) fn category_by_path(conn: &rusqlite::Connection, path: &str) -> Result<Option<i64>> {
    let mut parts = path.split('/').map(str::trim);
    let first = parts.next().unwrap_or("");
    let second = parts.next();
    let id = match second {
        None => conn
            .query_row(
                "SELECT id FROM categories WHERE parent_id IS NULL AND lower(name) = lower(?1)",
                [first],
                |r| r.get(0),
            )
            .optional()?,
        Some(child) => conn
            .query_row(
                "SELECT c.id FROM categories c JOIN categories p ON p.id = c.parent_id
                 WHERE lower(p.name) = lower(?1) AND lower(c.name) = lower(?2)",
                params![first, child],
                |r| r.get(0),
            )
            .optional()?,
    };
    Ok(id)
}

fn field_value<'a>(row: &'a Uncategorized, field: &str) -> &'a str {
    match field {
        "merchant" => row.merchant.as_deref().unwrap_or(""),
        "source_category" => row.source_category.as_deref().unwrap_or(""),
        _ => &row.description,
    }
}

impl Vault {
    pub fn review_queue(&self) -> Result<ReviewQueue> {
        let rows = uncategorized(&self.conn)?;
        let total: i64 = self.conn.query_row(
            "SELECT COALESCE(sum(abs(amount_cents)), 0) FROM transactions",
            [],
            |r| r.get(0),
        )?;
        let uncategorized_size: i64 = rows.iter().map(|r| r.amount.abs()).sum();
        let tenths = if total == 0 {
            1000
        } else {
            ((total - uncategorized_size) as i128 * 1000 / total as i128) as i64
        };
        Ok(ReviewQueue {
            uncategorized_count: rows.len() as i64,
            uncategorized_size: Cents(uncategorized_size),
            total_size: Cents(total),
            categorized_percent: format!("{}.{}", tenths / 10, tenths % 10),
            groups: crate::suggestions::with_suggestions(&self.conn, group_rows(&rows))?,
            merchants_to_suggest: self.merchants_to_suggest(usize::MAX)?.len(),
            starter_rules_available: self.missing_starter_rules()?.len(),
            merchant_list_available: auto_matches(&self.conn, None)?.len(),
            merchant_list_size: aureum_core::merchants::len(),
        })
    }

    /// Categorizes the group's transactions (`ids`). With `always` the
    /// group's key is also saved as a rule, which places every other
    /// uncategorized transaction with that key now and on future imports.
    pub fn categorize_group(
        &mut self,
        field: &str,
        key: &str,
        ids: &[i64],
        category_id: i64,
        always: bool,
    ) -> Result<usize> {
        if !["merchant", "description"].contains(&field) {
            return invalid("A group is by merchant or description.");
        }
        let exists: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM categories WHERE id = ?1)",
            [category_id],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(Error::Missing("That category"));
        }
        let rows = uncategorized(&self.conn)?;
        let ids: Vec<i64> = rows
            .iter()
            .filter(|r| {
                let (f, k) = group_of(&r.description, r.merchant.as_deref());
                ids.contains(&r.id) || (always && f == field && k == key)
            })
            .map(|r| r.id)
            .collect();
        if always {
            let existing: Option<(i64, Option<i64>)> = self
                .conn
                .query_row(
                    "SELECT id, month_day FROM rules WHERE field = ?1 AND lower(pattern) = ?2 AND account_id IS NULL",
                    params![field, key],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            self.save_rule(Rule {
                id: existing.map_or(0, |e| e.0),
                priority: OWNER_PRIORITY,
                field: field.to_owned(),
                pattern: key.to_owned(),
                account_id: None,
                category_id: Some(category_id),
                merchant: None,
                month_day: existing.and_then(|e| e.1),
            })?;
        }
        let tx = self.tx()?;
        {
            let mut stmt = tx.prepare(
                "UPDATE transactions SET category_id = ?1, category_by = ?2 WHERE id = ?3",
            )?;
            for id in &ids {
                stmt.execute(params![category_id, "group", id])?;
            }
        }
        tx.commit()?;
        Ok(ids.len())
    }

    fn missing_starter_rules(&self) -> Result<Vec<(&'static str, i64)>> {
        let mut existing = HashSet::new();
        let mut stmt = self
            .conn
            .prepare("SELECT lower(pattern) FROM rules WHERE field = 'description'")?;
        for p in stmt.query_map([], |r| r.get::<_, String>(0))? {
            existing.insert(p?);
        }
        let mut out = Vec::new();
        for (pattern, path) in STARTER_RULES {
            if existing.contains(*pattern) {
                continue;
            }
            if let Some(id) = category_by_path(&self.conn, path)? {
                out.push((*pattern, id));
            }
        }
        Ok(out)
    }

    /// Adds the bundled rules for common merchants that are not already
    /// rules, behind the owner's own rules, and runs all rules. Returns how
    /// many rules were added.
    pub fn add_starter_rules(&mut self) -> Result<usize> {
        let missing = self.missing_starter_rules()?;
        let tx = self.tx()?;
        for (pattern, category_id) in &missing {
            tx.execute(
                "INSERT INTO rules (priority, field, pattern, category_id, origin)
                 VALUES (?1, 'description', ?2, ?3, 'starter')",
                params![STARTER_PRIORITY, pattern, category_id],
            )?;
        }
        fill_uncategorized(&tx)?;
        let listed = merchant_list_matches(&tx, None)?;
        apply_list_matches(&tx, &listed)?;
        tx.commit()?;
        Ok(missing.len())
    }

    /// The distinct merchant names still uncategorized, without amounts,
    /// accounts or long digit runs, for drafting rules outside the app.
    pub fn merchant_names(&self) -> Result<Vec<MerchantName>> {
        let rows = uncategorized(&self.conn)?;
        Ok(group_rows(&rows)
            .into_iter()
            .map(|g| MerchantName {
                field: g.field,
                key: mask_numbers(&g.key),
                count: g.count,
                samples: g.samples.iter().map(|s| mask_numbers(s)).collect(),
            })
            .collect())
    }

    /// Checks drafted rules against the categories and the uncategorized
    /// transactions without saving anything.
    pub fn check_rule_suggestions(
        &self,
        suggestions: Vec<RuleSuggestion>,
    ) -> Result<Vec<CheckedSuggestion>> {
        let rows = uncategorized(&self.conn)?;
        let mut taken: HashSet<i64> = HashSet::new();
        let mut out = Vec::new();
        for s in suggestions {
            let pattern = s.pattern.trim().to_lowercase();
            let category_id = category_by_path(&self.conn, &s.category)?;
            let problem =
                if !["description", "merchant", "source_category"].contains(&s.field.as_str()) {
                    Some("matches an unknown field".to_owned())
                } else if pattern.is_empty() {
                    Some("has no text to match".to_owned())
                } else if s.category.trim().is_empty() {
                    Some("names no category yet".to_owned())
                } else if category_id.is_none() {
                    Some(format!(
                        "names a category that does not exist: {}",
                        s.category
                    ))
                } else {
                    None
                };
            let (mut matches, mut size) = (0, 0);
            if category_id.is_some() || problem.as_deref().is_some_and(|p| p.starts_with("names")) {
                for r in &rows {
                    if !taken.contains(&r.id)
                        && field_value(r, &s.field).to_lowercase().contains(&pattern)
                    {
                        taken.insert(r.id);
                        matches += 1;
                        size += r.amount.abs();
                    }
                }
            }
            out.push(CheckedSuggestion {
                suggestion: s,
                category_id,
                matches,
                size: Cents(size),
                problem,
            });
        }
        Ok(out)
    }

    /// Saves reviewed suggestions as rules and runs all rules. Returns how
    /// many transactions were categorized.
    pub fn add_rule_suggestions(&mut self, suggestions: Vec<RuleSuggestion>) -> Result<usize> {
        let checked = self.check_rule_suggestions(suggestions)?;
        if let Some(bad) = checked.iter().find(|c| c.problem.is_some()) {
            return invalid(format!(
                "The rule for {:?} {}.",
                bad.suggestion.pattern,
                bad.problem.as_deref().unwrap_or("")
            ));
        }
        let tx = self.tx()?;
        for c in &checked {
            let origin = match c.suggestion.origin.as_deref() {
                None | Some("claude") => "claude",
                Some("empower") => "empower",
                Some(other) => return invalid(format!("{other:?} is not a rule origin.")),
            };
            let merchant = c
                .suggestion
                .merchant
                .as_deref()
                .map(str::trim)
                .filter(|m| !m.is_empty());
            tx.execute(
                "INSERT INTO rules (priority, field, pattern, category_id, merchant, origin)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    OWNER_PRIORITY,
                    c.suggestion.field,
                    c.suggestion.pattern.trim(),
                    c.category_id,
                    merchant,
                    origin
                ],
            )?;
        }
        let filled = fill_uncategorized(&tx)?;
        tx.commit()?;
        Ok(filled)
    }

    /// Reads an Empower transactions download and records each row's
    /// category as the bank category of the matching Aureum transaction
    /// (same amount, dates within 3 days), where none is set. Returns one
    /// drafted rule per Empower category for the owner to review.
    pub fn apply_empower_hints(&mut self, text: &str) -> Result<EmpowerHints> {
        let rows = aureum_core::ingest::empower::parse_transactions(text)
            .map_err(|e| Error::Invalid(e.to_string()))?;
        let tx = self.tx()?;
        let (first, last): (Option<String>, Option<String>) =
            tx.query_row("SELECT min(date), max(date) FROM transactions", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        // Every transaction is a candidate, hinted or not, so loading the
        // same download again pairs each row with the same transaction.
        let mut candidates: HashMap<i64, Vec<(i64, i64)>> = HashMap::new();
        let mut hinted = HashSet::new();
        {
            let mut stmt = tx.prepare(
                "SELECT id, CAST(julianday(date) AS INTEGER), amount_cents, source_category IS NOT NULL
                 FROM transactions",
            )?;
            let found = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, bool>(3)?,
                ))
            })?;
            for f in found {
                let (id, day, amount, has_hint) = f?;
                candidates.entry(amount.abs()).or_default().push((id, day));
                if has_hint {
                    hinted.insert(id);
                }
            }
        }
        let mut used = HashSet::new();
        let (mut matched, mut unmatched_in_range) = (0, 0);
        let mut per_category: BTreeMap<String, String> = BTreeMap::new();
        {
            let mut set =
                tx.prepare("UPDATE transactions SET source_category = ?1 WHERE id = ?2")?;
            let mut day_of = tx.prepare("SELECT CAST(julianday(?1) AS INTEGER)")?;
            for row in &rows {
                let category = row.category.trim();
                if category.is_empty() || category.eq_ignore_ascii_case("uncategorized") {
                    continue;
                }
                per_category
                    .entry(category.to_lowercase())
                    .or_insert_with(|| category.to_owned());
                let day: i64 = day_of.query_row([&row.date], |r| r.get(0))?;
                let best = candidates
                    .get(&row.amount.0.abs())
                    .into_iter()
                    .flatten()
                    .filter(|(id, d)| !used.contains(id) && (d - day).abs() <= 3)
                    .min_by_key(|(id, d)| ((d - day).abs(), *id));
                match best {
                    Some((id, _)) => {
                        used.insert(*id);
                        if !hinted.contains(id) {
                            set.execute(params![category, id])?;
                        }
                        matched += 1;
                    }
                    None => {
                        let inside = first.as_deref().is_some_and(|f| row.date.as_str() >= f)
                            && last.as_deref().is_some_and(|l| row.date.as_str() <= l);
                        if inside {
                            unmatched_in_range += 1;
                        }
                    }
                }
            }
        }
        tx.commit()?;
        let suggestions = per_category
            .into_iter()
            .map(|(lower, name)| RuleSuggestion {
                field: "source_category".into(),
                pattern: name,
                category: EMPOWER_CATEGORIES
                    .iter()
                    .find(|(e, _)| *e == lower)
                    .map(|(_, path)| (*path).to_owned())
                    .unwrap_or_default(),
                merchant: None,
                origin: Some("empower".into()),
            })
            .collect();
        let mut suggestions = self.check_rule_suggestions(suggestions)?;
        suggestions.sort_by_key(|a| std::cmp::Reverse(a.size.0));
        Ok(EmpowerHints {
            rows: rows.len() as i64,
            matched,
            unmatched_in_range,
            suggestions,
        })
    }

    /// Categorizes uncategorized transactions from well-known merchants on
    /// Aureum's bundled list. Returns how many it placed.
    pub fn apply_merchant_list(&mut self) -> Result<usize> {
        let tx = self.tx()?;
        let found = auto_matches(&tx, None)?;
        apply_list_matches(&tx, &found)?;
        tx.commit()?;
        Ok(found.len())
    }

    /// Pairs money leaving one account with the same amount arriving in
    /// another within a few days. With `apply` the pairs are categorized
    /// as transfers.
    pub fn match_transfers(&mut self, apply: bool) -> Result<Vec<TransferMatch>> {
        let tx = self.tx()?;
        let found = transfer_matches(&tx)?;
        if apply {
            apply_transfers(&tx, &found)?;
            tx.commit()?;
        }
        Ok(found)
    }
}

/// Runs the rules but changes only transactions with no category, so
/// adding rules from the Review page never moves what is already
/// categorized (the preview counts only those rows).
fn fill_uncategorized(tx: &rusqlite::Connection) -> Result<usize> {
    let open: HashSet<i64> = uncategorized(tx)?.iter().map(|r| r.id).collect();
    let matches: Vec<_> = categories::rule_matches(tx, None)?
        .into_iter()
        .filter(|m| m.category_id.is_some() && open.contains(&m.transaction_id))
        .collect();
    categories::apply_matches(tx, &matches)?;
    Ok(matches.len())
}

/// The category a list path names in the owner's tree, or its parent when
/// the owner has no such child.
pub(crate) fn list_category(
    conn: &rusqlite::Connection,
    cache: &mut HashMap<&'static str, Option<i64>>,
    path: &'static str,
) -> Result<Option<i64>> {
    if let Some(id) = cache.get(path) {
        return Ok(*id);
    }
    let mut id = category_by_path(conn, path)?;
    if id.is_none()
        && let Some((parent, _)) = path.split_once('/')
    {
        id = category_by_path(conn, parent.trim())?;
    }
    cache.insert(path, id);
    Ok(id)
}

/// Uncategorized money out (no split, not left alone by the owner) whose
/// merchant is on the bundled list. `only_import` limits it to one import.
/// Money in is left alone: a refund or an insurer's payout is not spending.
pub(crate) fn merchant_list_matches(
    conn: &rusqlite::Connection,
    only_import: Option<i64>,
) -> Result<Vec<ListMatch>> {
    let mut stmt = conn.prepare(
        "SELECT t.id, t.description, t.merchant
         FROM transactions t JOIN accounts a ON a.id = t.account_id
         WHERE t.category_id IS NULL AND (t.category_by IS NULL OR t.category_by = 'rule')
           AND t.amount_cents < 0 AND a.kind != 'income_stream'
           AND (?1 IS NULL OR t.import_id = ?1)
           AND NOT EXISTS (SELECT 1 FROM splits s WHERE s.transaction_id = t.id)
         ORDER BY t.date, t.id",
    )?;
    let rows: Vec<(i64, String, Option<String>)> = stmt
        .query_map([only_import], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut cache = HashMap::new();
    let mut out = Vec::new();
    for (id, description, merchant) in rows {
        let Some(m) = aureum_core::merchants::lookup(&description, merchant.as_deref()) else {
            continue;
        };
        if let Some(category_id) = list_category(conn, &mut cache, m.category)? {
            out.push(ListMatch {
                transaction_id: id,
                category_id,
                merchant: m.name,
            });
        }
    }
    Ok(out)
}

/// What a description says about itself: money in that names interest or
/// dividends is interest and dividends, and money out that names an
/// interest or finance charge is a fee. Returns the category path.
pub fn money_word_category(description: &str, amount: i64) -> Option<&'static str> {
    let d = description.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| d.contains(w));
    if amount > 0 && has(&["interest", "dividend", "int earned", "int pymt", "int pmt"]) {
        return Some("Income / Interest and dividends");
    }
    if amount < 0
        && has(&[
            "interest charge",
            "interest charged",
            "purchase interest",
            "finance charge",
        ])
    {
        return Some("Fees and charges");
    }
    None
}

/// The merchant list's matches (for one import, or all) plus every
/// uncategorized transaction that says it is interest or dividends.
pub(crate) fn auto_matches(
    conn: &rusqlite::Connection,
    only_import: Option<i64>,
) -> Result<Vec<ListMatch>> {
    let mut found = merchant_list_matches(conn, only_import)?;
    for w in money_word_matches(conn)? {
        if !found.iter().any(|l| l.transaction_id == w.transaction_id) {
            found.push(w);
        }
    }
    Ok(found)
}

/// Uncategorized transactions whose description says they are interest,
/// dividends or an interest charge; see [`money_word_category`].
pub(crate) fn money_word_matches(conn: &rusqlite::Connection) -> Result<Vec<ListMatch>> {
    let mut stmt = conn.prepare(
        "SELECT t.id, t.description, t.amount_cents
         FROM transactions t JOIN accounts a ON a.id = t.account_id
         WHERE t.category_id IS NULL AND (t.category_by IS NULL OR t.category_by = 'rule')
           AND a.kind != 'income_stream'
           AND NOT EXISTS (SELECT 1 FROM splits s WHERE s.transaction_id = t.id)
         ORDER BY t.date, t.id",
    )?;
    let rows: Vec<(i64, String, i64)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut cache = HashMap::new();
    let mut out = Vec::new();
    for (id, description, amount) in rows {
        let Some(path) = money_word_category(&description, amount) else {
            continue;
        };
        if let Some(category_id) = list_category(conn, &mut cache, path)? {
            out.push(ListMatch {
                transaction_id: id,
                category_id,
                merchant: "",
            });
        }
    }
    Ok(out)
}

/// Sets each match's category, marked as placed by the merchant list, and
/// its merchant name where the bank sent none.
pub(crate) fn apply_list_matches(tx: &rusqlite::Connection, found: &[ListMatch]) -> Result<()> {
    let mut stmt = tx.prepare(
        "UPDATE transactions SET category_id = ?2, category_by = 'merchants',
                merchant = COALESCE(NULLIF(trim(merchant), ''), NULLIF(?3, ''))
         WHERE id = ?1",
    )?;
    for m in found {
        stmt.execute(params![m.transaction_id, m.category_id, m.merchant])?;
    }
    Ok(())
}

pub(crate) fn transfer_matches(tx: &rusqlite::Connection) -> Result<Vec<TransferMatch>> {
    let category = |name: &str| category_by_path(tx, &format!("Transfers / {name}"));
    let (Some(card), Some(between)) = (
        category("Credit card payment")?,
        category("Between accounts")?,
    ) else {
        return Ok(Vec::new());
    };
    let investment = category("Investment contribution")?.unwrap_or(between);
    let payout = category_by_path(tx, "Income / Other income")?;

    struct Row {
        id: i64,
        day: i64,
        date: String,
        amount: i64,
        account_id: i64,
        account: String,
        kind: String,
        /// Uncategorized, as opposed to a leg a rule already called a transfer.
        open: bool,
    }
    // A leg a rule already called a transfer (say a card's "payment thank
    // you" imported before the checking side) can still pair with an open
    // leg; a pair needs at least one open leg.
    let mut stmt = tx.prepare(
        "SELECT t.id, CAST(julianday(t.date) AS INTEGER), t.date, t.amount_cents, t.account_id, a.name, a.kind,
                t.category_id IS NULL
         FROM transactions t JOIN accounts a ON a.id = t.account_id
         LEFT JOIN categories c ON c.id = t.category_id
         WHERE ((t.category_id IS NULL AND t.category_by IS NULL)
                OR (t.category_by = 'rule' AND c.kind = 'transfer'))
           AND t.pending = 0
           AND t.amount_cents != 0
           AND NOT EXISTS (SELECT 1 FROM splits s WHERE s.transaction_id = t.id)
         ORDER BY t.date, t.id",
    )?;
    let rows: Vec<Row> = stmt
        .query_map([], |r| {
            Ok(Row {
                id: r.get(0)?,
                day: r.get(1)?,
                date: r.get(2)?,
                amount: r.get(3)?,
                account_id: r.get(4)?,
                account: r.get(5)?,
                kind: r.get(6)?,
                open: r.get(7)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut incoming: HashMap<i64, Vec<usize>> = HashMap::new();
    for (i, r) in rows.iter().enumerate() {
        if r.amount > 0 {
            incoming.entry(r.amount).or_default().push(i);
        }
    }
    // Candidate pairs, closest dates first.
    let mut pairs: Vec<(i64, usize, usize)> = Vec::new();
    for (i, out) in rows.iter().enumerate().filter(|(_, r)| r.amount < 0) {
        // Rows come back in date order, so each amount's list is sorted by
        // day; only look at the few days either side.
        let same = incoming.get(&-out.amount).map(Vec::as_slice).unwrap_or(&[]);
        let start = same.partition_point(|&j| rows[j].day < out.day - TRANSFER_DAYS);
        for &j in same[start..]
            .iter()
            .take_while(|&&j| rows[j].day <= out.day + TRANSFER_DAYS)
        {
            let gap = (rows[j].day - out.day).abs();
            if rows[j].account_id != out.account_id
                && gap <= TRANSFER_DAYS
                && (out.open || rows[j].open)
            {
                pairs.push((gap, i, j));
            }
        }
    }
    pairs.sort();
    let mut used = HashSet::new();
    let mut found = Vec::new();
    for (_, i, j) in pairs {
        if used.contains(&i) || used.contains(&j) {
            continue;
        }
        used.insert(i);
        used.insert(j);
        let (out, inn) = (&rows[i], &rows[j]);
        let category_id = if out.kind == "credit_card" || inn.kind == "credit_card" {
            card
        } else if ["brokerage", "retirement"].contains(&inn.kind.as_str())
            && !["brokerage", "retirement"].contains(&out.kind.as_str())
        {
            investment
        } else {
            between
        };
        let in_category_id = match payout {
            Some(income) if out.kind == "income_stream" && inn.kind != "income_stream" => income,
            _ => category_id,
        };
        found.push(TransferMatch {
            out_id: out.id,
            in_id: inn.id,
            date: out.date.clone(),
            amount: Cents(-out.amount),
            out_account: out.account.clone(),
            in_account: inn.account.clone(),
            category_id,
            in_category_id,
        });
    }
    found.sort_by(|a, b| a.date.cmp(&b.date).then(a.out_id.cmp(&b.out_id)));
    Ok(found)
}

pub(crate) fn apply_transfers(tx: &rusqlite::Connection, found: &[TransferMatch]) -> Result<()> {
    let mut stmt = tx.prepare(
        "UPDATE transactions SET category_id = ?1, category_by = 'transfer' WHERE id = ?2",
    )?;
    for m in found {
        stmt.execute(params![m.category_id, m.out_id])?;
        stmt.execute(params![m.in_category_id, m.in_id])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merchant_keys_drop_prefixes_and_numbers() {
        let cases = [
            ("WHOLE FOODS #12", "whole foods"),
            ("SQ *BLUE BOTTLE COFFEE", "blue bottle coffee"),
            ("AMAZON.COM*AB12CD", "amazon.com"),
            (
                "PURCHASE AUTHORIZED ON 10/12 SHELL OIL 57444 RICHMOND VA",
                "shell oil",
            ),
            ("POS DEBIT HARRIS TEETER 0123", "harris teeter"),
            ("TST* CARYTOWN BURGERS", "carytown burgers"),
            ("NETFLIX.COM", "netflix.com"),
            (
                "DOMINION ENERGY VA BILLPAY 1234567",
                "dominion energy va billpay",
            ),
            ("1234", "1234"),
            ("Payment Thank You - Web", "payment thank you"),
        ];
        for (description, key) in cases {
            let got = merchant_key(description);
            assert_eq!(got, key, "{description}");
            assert!(description.to_lowercase().contains(&got));
        }
    }

    #[test]
    fn long_digit_runs_are_masked() {
        assert_eq!(
            mask_numbers("TRANSFER TO 123456789 REF 12"),
            "TRANSFER TO #### REF 12"
        );
        assert_eq!(mask_numbers("7-ELEVEN 2201"), "7-ELEVEN ####");
    }
}
