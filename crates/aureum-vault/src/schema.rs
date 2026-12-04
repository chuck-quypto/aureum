//! The database schema. Version 1 is the baseline; later changes append a
//! numbered step to `MIGRATIONS` and never edit an earlier one.

use crate::{Error, Result, check_date, invalid, returns};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;

pub const VERSION: i64 = 19;
const RETURN_HISTORY_REPAIRED: &str = "return_history_repaired";

const V1: &str = r#"
CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE accounts (
    id            INTEGER PRIMARY KEY,
    name          TEXT NOT NULL,
    kind          TEXT NOT NULL,
    institution   TEXT,
    mask          TEXT,
    -- taxable, traditional, roth, hsa
    tax_treatment TEXT NOT NULL DEFAULT 'taxable',
    archived      INTEGER NOT NULL DEFAULT 0
);

-- Which source accounts feed which Aureum account. Two sources can map to one account.
CREATE TABLE account_sources (
    source            TEXT NOT NULL,
    source_account_id TEXT NOT NULL,
    account_id        INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    PRIMARY KEY (source, source_account_id)
);

CREATE TABLE categories (
    id        INTEGER PRIMARY KEY,
    parent_id INTEGER REFERENCES categories(id) ON DELETE SET NULL,
    name      TEXT NOT NULL,
    kind      TEXT NOT NULL CHECK (kind IN ('income', 'expense', 'transfer'))
);

CREATE TABLE imports (
    id          INTEGER PRIMARY KEY,
    source      TEXT NOT NULL,
    file_name   TEXT,
    imported_at TEXT NOT NULL,
    added       INTEGER NOT NULL,
    updated     INTEGER NOT NULL,
    skipped     INTEGER NOT NULL,
    warnings    TEXT NOT NULL DEFAULT '[]'
);

CREATE TABLE transactions (
    id              INTEGER PRIMARY KEY,
    account_id      INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    date            TEXT NOT NULL,
    amount_cents    INTEGER NOT NULL,
    description     TEXT NOT NULL,
    merchant        TEXT,
    category_id     INTEGER REFERENCES categories(id) ON DELETE SET NULL,
    -- who set the category: 'user' or 'rule'; rules never overwrite 'user'
    category_by     TEXT,
    note            TEXT,
    pending         INTEGER NOT NULL DEFAULT 0,
    source          TEXT NOT NULL,
    source_txn_id   TEXT NOT NULL,
    source_category TEXT,
    raw_json        TEXT,
    imported_at     TEXT NOT NULL,
    import_id       INTEGER REFERENCES imports(id) ON DELETE SET NULL,
    -- the owner corrected date, amount or description; imports leave those alone
    user_edited     INTEGER NOT NULL DEFAULT 0,
    UNIQUE (source, account_id, source_txn_id)
);
CREATE INDEX transactions_date ON transactions (date);
CREATE INDEX transactions_account_date ON transactions (account_id, date);
CREATE INDEX transactions_category ON transactions (category_id);

CREATE TABLE balances (
    account_id    INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    as_of         TEXT NOT NULL,
    balance_cents INTEGER NOT NULL,
    source        TEXT NOT NULL,
    PRIMARY KEY (account_id, as_of)
);

CREATE TABLE rules (
    id          INTEGER PRIMARY KEY,
    priority    INTEGER NOT NULL,
    field       TEXT NOT NULL CHECK (field IN ('description', 'merchant', 'source_category')),
    pattern     TEXT NOT NULL,
    account_id  INTEGER REFERENCES accounts(id) ON DELETE CASCADE,
    category_id INTEGER REFERENCES categories(id) ON DELETE CASCADE,
    merchant    TEXT
);

-- The parts of a split transaction; their sum must equal the transaction amount.
CREATE TABLE splits (
    transaction_id INTEGER NOT NULL REFERENCES transactions(id) ON DELETE CASCADE,
    position       INTEGER NOT NULL,
    category_id    INTEGER REFERENCES categories(id) ON DELETE SET NULL,
    amount_cents   INTEGER NOT NULL,
    note           TEXT,
    PRIMARY KEY (transaction_id, position)
);

CREATE TABLE budgets (
    category_id  INTEGER NOT NULL REFERENCES categories(id) ON DELETE CASCADE,
    month        TEXT NOT NULL,
    amount_cents INTEGER NOT NULL,
    rollover     INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (category_id, month)
);

CREATE TABLE holdings (
    account_id       INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    as_of            TEXT NOT NULL,
    symbol           TEXT NOT NULL,
    name             TEXT,
    quantity         TEXT NOT NULL,
    price            TEXT,
    value_cents      INTEGER NOT NULL,
    cost_basis_cents INTEGER,
    source           TEXT NOT NULL,
    PRIMARY KEY (account_id, as_of, symbol)
);


CREATE TABLE scenarios (
    id          INTEGER PRIMARY KEY,
    name        TEXT NOT NULL,
    inputs_json TEXT NOT NULL,
    created_at  TEXT NOT NULL,
    updated_at  TEXT NOT NULL
);

-- One row per category amount: a split transaction contributes its parts,
-- any other transaction contributes itself.
CREATE VIEW ledger AS
SELECT t.id AS transaction_id,
       t.account_id,
       t.date,
       t.pending,
       CASE WHEN s.transaction_id IS NULL THEN t.category_id ELSE s.category_id END AS category_id,
       COALESCE(s.amount_cents, t.amount_cents) AS amount_cents
FROM transactions t
LEFT JOIN splits s ON s.transaction_id = t.id;
"#;

/// Version 2 records where each category came from, so the owner's picks
/// and corrections can later serve as labelled examples.
/// `transactions.category_by` is then one of:
/// - `user`: the owner picked it on one transaction (or split it, or cleared it)
/// - `group`: the owner picked it for a merchant group on the Review page
/// - `rule`: rule `rule_id` set it; `rules.origin` says who wrote the rule
/// - `transfer`: the transfer matcher paired it with the other side
/// - `merchants`: Aureum's bundled merchant list placed it (no column change)
/// - `suggester`: a category suggester placed it (version 5)
///
/// `rule_id` is kept when the owner later changes a rule's pick, so a
/// correction shows both the rule's category and the owner's.
const V2: &str = r#"
-- owner, starter (bundled), claude (drafted and reviewed), empower (hint mapping)
ALTER TABLE rules ADD COLUMN origin TEXT NOT NULL DEFAULT 'owner';
ALTER TABLE transactions ADD COLUMN rule_id INTEGER;
"#;

/// Version 3 lets a payment count toward the month it is for when the bank
/// posts it a few days early or late:
/// - `rules.month_day` (1 to 31): matching transactions count toward the
///   month whose day `month_day` is nearest their date.
/// - `transactions.budget_date`: that day, when it differs from `date`.
///
/// The ledger, which budgets and reports read, uses `budget_date` and leaves
/// out income-stream accounts: their payouts are counted where they land.
/// Payouts already paired with their income-stream withdrawal as transfers
/// become income.
const V3: &str = r#"
ALTER TABLE rules ADD COLUMN month_day INTEGER;
ALTER TABLE transactions ADD COLUMN budget_date TEXT;
DROP VIEW ledger;
CREATE VIEW ledger AS
SELECT t.id AS transaction_id,
       t.account_id,
       COALESCE(t.budget_date, t.date) AS date,
       t.pending,
       CASE WHEN s.transaction_id IS NULL THEN t.category_id ELSE s.category_id END AS category_id,
       COALESCE(s.amount_cents, t.amount_cents) AS amount_cents
FROM transactions t
JOIN accounts a ON a.id = t.account_id AND a.kind != 'income_stream'
LEFT JOIN splits s ON s.transaction_id = t.id;
UPDATE transactions SET category_id = (
    SELECT c.id FROM categories c JOIN categories p ON p.id = c.parent_id
    WHERE p.name = 'Income' AND c.name = 'Other income')
WHERE category_by = 'transfer' AND amount_cents > 0
  AND EXISTS (SELECT 1 FROM categories c JOIN categories p ON p.id = c.parent_id
              WHERE p.name = 'Income' AND c.name = 'Other income')
  AND EXISTS (SELECT 1 FROM transactions o JOIN accounts a ON a.id = o.account_id
              WHERE a.kind = 'income_stream' AND o.amount_cents = -transactions.amount_cents
                AND o.category_by = 'transfer'
                AND abs(julianday(o.date) - julianday(transactions.date)) <= 5);
"#;

/// Virtual transactions: entries no bank sends, kept so budgets and cash
/// flow match how the owner thinks about the money. A gross-up adds the
/// same amount as income and as an expense each month (Medicare Part B
/// taken out of Social Security). A set-aside charges a category a fixed
/// amount each month and moves the real payments in that category out to
/// the reserve, so a $6,000 bill twice a year budgets as $1,000 a month.
const V4: &str = r#"
CREATE TABLE virtual_schedules (
    id                 INTEGER PRIMARY KEY,
    name               TEXT NOT NULL,
    kind               TEXT NOT NULL CHECK (kind IN ('gross_up', 'set_aside')),
    amount_cents       INTEGER NOT NULL CHECK (amount_cents > 0),
    day                INTEGER NOT NULL DEFAULT 1 CHECK (day BETWEEN 1 AND 28),
    start_month        TEXT NOT NULL,
    end_month          TEXT,
    category_id        INTEGER NOT NULL REFERENCES categories(id) ON DELETE CASCADE,
    income_category_id INTEGER REFERENCES categories(id) ON DELETE CASCADE
);
DROP VIEW ledger;
CREATE VIEW bank_ledger AS
SELECT t.id AS transaction_id,
       t.account_id,
       COALESCE(t.budget_date, t.date) AS date,
       t.pending,
       CASE WHEN s.transaction_id IS NULL THEN t.category_id ELSE s.category_id END AS category_id,
       COALESCE(s.amount_cents, t.amount_cents) AS amount_cents
FROM transactions t
JOIN accounts a ON a.id = t.account_id AND a.kind != 'income_stream'
LEFT JOIN splits s ON s.transaction_id = t.id;
CREATE VIEW virtual_ledger AS
WITH RECURSIVE months(schedule_id, month) AS (
    SELECT id, start_month FROM virtual_schedules
    UNION ALL
    SELECT m.schedule_id, strftime('%Y-%m', m.month || '-01', '+1 month')
    FROM months m JOIN virtual_schedules v ON v.id = m.schedule_id
    WHERE strftime('%Y-%m', m.month || '-01', '+1 month')
          <= min(COALESCE(v.end_month, '9999-12'), strftime('%Y-%m', 'now', 'localtime'))
)
SELECT v.id AS schedule_id, m.month || '-' || printf('%02d', v.day) AS date,
       v.category_id, -v.amount_cents AS amount_cents, 'charge' AS role, NULL AS transaction_id
FROM months m JOIN virtual_schedules v ON v.id = m.schedule_id
WHERE m.month <= strftime('%Y-%m', 'now', 'localtime')
UNION ALL
SELECT v.id, m.month || '-' || printf('%02d', v.day), v.income_category_id, v.amount_cents, 'income', NULL
FROM months m JOIN virtual_schedules v ON v.id = m.schedule_id
WHERE v.kind = 'gross_up' AND v.income_category_id IS NOT NULL
  AND m.month <= strftime('%Y-%m', 'now', 'localtime')
UNION ALL
SELECT v.id, b.date, v.category_id, -b.amount_cents, 'paid', b.transaction_id
FROM bank_ledger b JOIN virtual_schedules v
  ON v.kind = 'set_aside' AND b.category_id = v.category_id
 AND b.date >= v.start_month || '-01'
 AND (v.end_month IS NULL OR b.date <= v.end_month || '-31');
CREATE VIEW ledger AS
SELECT transaction_id, account_id, date, pending, category_id, amount_cents FROM bank_ledger
UNION ALL
SELECT NULL, NULL, date, 0, category_id, amount_cents FROM virtual_ledger;
"#;

/// Version 5 stores what a category suggester (a hosted model, later perhaps a local one) said
/// about each merchant group, so it is asked once; see `suggestions.rs`.
/// Transactions it places have `category_by = 'suggester'`, and rules made
/// from its answers have `origin = 'suggester'`.
const V5: &str = crate::suggestions::SCHEMA;

/// Version 6 keeps a transaction's old category when an accepted category
/// health proposal (a merge, split or rule change) moves it; see `health.rs`.
const V6: &str = crate::health::SCHEMA;

/// Version 7: everyday or big-ticket spending. A category with no tier takes its
/// parent's, and everyday when neither has one; a transaction can be moved
/// to the other tier on its own (1 big-ticket, 0 everyday, NULL its category's).
const V7: &str = r#"
ALTER TABLE categories ADD COLUMN tier TEXT CHECK (tier IN ('everyday', 'big_ticket'));
ALTER TABLE transactions ADD COLUMN big_ticket INTEGER CHECK (big_ticket IN (0, 1));
"#;

/// Version 8: the two budgets. An income category is recurring (it pays the
/// everyday budget) or other (a refund, a gift); none goes by its name. A
/// Decum project is one named item of a year's Decum budget, and a
/// transaction assigned to one counts as Decum; see `decum.rs`.
const V8: &str = crate::decum::SCHEMA;

/// Version 9: cash set aside for Decum by hand; see `decum.rs`.
const V9: &str = crate::decum::FUNDING_SCHEMA;

/// Version 10: who set a category by hand. A shared vault is used from more
/// than one computer, each with its own "who's using Aureum" name, which the
/// shell writes to the `session_user` meta key at unlock. These triggers copy
/// it onto every owner categorization, whichever command made it, and clear
/// it when a rule or another automatic step takes over.
const V10: &str = r#"
ALTER TABLE transactions ADD COLUMN category_who TEXT;
CREATE TRIGGER transactions_category_who_insert AFTER INSERT ON transactions
BEGIN
    UPDATE transactions SET category_who = CASE WHEN NEW.category_by IN ('user', 'group')
        THEN (SELECT value FROM meta WHERE key = 'session_user') END
    WHERE id = NEW.id;
END;
CREATE TRIGGER transactions_category_who_update AFTER UPDATE OF category_id, category_by ON transactions
BEGIN
    UPDATE transactions SET category_who = CASE WHEN NEW.category_by IN ('user', 'group')
        THEN (SELECT value FROM meta WHERE key = 'session_user') END
    WHERE id = NEW.id;
END;
"#;

/// Version 11: income streams, the payments the owner expects each month;
/// see `income_streams.rs`.
const V11: &str = crate::income_streams::SCHEMA;
const V12: &str = crate::income_streams::EXTRA_SCHEMA;

const V13: &str = r#"
CREATE INDEX transactions_effective_date ON transactions (COALESCE(budget_date, date));
CREATE INDEX transactions_payee_date ON transactions (lower(COALESCE(merchant, description)), date)
    WHERE amount_cents < 0;
"#;

// Older CSV source IDs lost the spelling. An existing display name cannot recover it.
const V14: &str = "ALTER TABLE account_sources ADD COLUMN csv_name TEXT";

// Older balances don't distinguish reported amounts from sums of holdings.
const V15: &str = "ALTER TABLE balances ADD COLUMN from_holdings INTEGER NOT NULL DEFAULT 0;";

// An empty observation travels with the other dated holdings when accounts merge.
const V16: &str = r#"
ALTER TABLE holdings ADD COLUMN empty_snapshot INTEGER NOT NULL DEFAULT 0;
CREATE VIEW accounts_with_investments AS
SELECT id FROM accounts a WHERE a.kind IN ('brokerage', 'retirement')
   OR EXISTS (SELECT 1 FROM holdings WHERE account_id = a.id AND empty_snapshot = 0);
CREATE VIEW current_holdings AS
SELECT h.*, a.name AS account_name, a.tax_treatment
FROM accounts a JOIN holdings h ON h.account_id = a.id
    AND h.as_of = (SELECT max(as_of) FROM holdings WHERE account_id = a.id)
WHERE a.archived = 0 AND a.kind != 'income_stream'
  AND (h.empty_snapshot = 0 OR a.id IN (SELECT id FROM accounts_with_investments));
"#;

// Returns and distributions follow money on its posting date, including each transfer in a split.
const V17: &str = r#"
CREATE VIEW posted_transfers AS
SELECT t.id AS transaction_id, t.account_id, t.date, coalesce(s.amount_cents, t.amount_cents) AS amount_cents
FROM transactions t LEFT JOIN splits s ON s.transaction_id = t.id
JOIN categories c ON c.id = CASE WHEN s.transaction_id IS NULL THEN t.category_id ELSE s.category_id END
WHERE t.pending = 0 AND c.kind = 'transfer';

-- V16 merges could retain an empty observation and securities on the same day.
-- Use the surviving statement source or valuation where it distinguishes the two.
WITH mixed AS (
    SELECT e.account_id, e.as_of, b.balance_cents, b.from_holdings, b.source,
           e.source = b.source AS matches_empty, max(p.source = b.source) AS matches_positions,
           sum(p.value_cents) AS positions_value
    FROM holdings e JOIN holdings p USING (account_id, as_of) JOIN balances b USING (account_id, as_of)
    WHERE e.empty_snapshot = 1 AND p.empty_snapshot = 0 GROUP BY e.account_id, e.as_of
)
DELETE FROM holdings WHERE (account_id, as_of, empty_snapshot) IN (
    SELECT account_id, as_of, CASE
        WHEN source != 'manual' AND matches_empty != matches_positions THEN matches_positions
        WHEN balance_cents = 0 AND positions_value != 0 THEN 0
        WHEN from_holdings = 1 AND balance_cents != 0 THEN 1
    END FROM mixed
);
"#;

const V18: &str = r#"
-- Only a nonzero balance derived from positions rules out the empty observation.
-- Independently reported balances can arrive separately from either holdings feed.
DELETE FROM holdings AS e WHERE empty_snapshot = 1 AND EXISTS (
    SELECT 1 FROM balances b JOIN holdings p USING (account_id, as_of)
    WHERE b.account_id = e.account_id AND b.as_of = e.as_of
      AND b.from_holdings = 1 AND b.balance_cents != 0 AND p.empty_snapshot = 0);

-- Show the recorded empty valuation for a mixed zero-balance date. Keep its
-- positions and basis on disk so correcting the balance can recover them.
DROP VIEW current_holdings;
CREATE VIEW current_holdings AS
SELECT h.*, a.name AS account_name, a.tax_treatment
FROM accounts a JOIN holdings h ON h.account_id = a.id
    AND h.as_of = (SELECT max(as_of) FROM holdings WHERE account_id = a.id)
WHERE a.archived = 0 AND a.kind != 'income_stream'
  AND (h.empty_snapshot = 0 OR a.id IN (SELECT id FROM accounts_with_investments))
  AND (h.empty_snapshot = 1 OR NOT EXISTS (
      SELECT 1 FROM holdings e JOIN balances b USING (account_id, as_of)
      WHERE e.account_id = h.account_id AND e.as_of = h.as_of AND e.empty_snapshot = 1 AND b.balance_cents = 0));

-- Keep discarded source identities out of the merged account on re-import.
CREATE TABLE IF NOT EXISTS merge_excluded_transactions (
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    source TEXT NOT NULL,
    source_txn_id TEXT NOT NULL,
    PRIMARY KEY (account_id, source, source_txn_id)
);
CREATE TRIGGER IF NOT EXISTS keep_merge_choices BEFORE INSERT ON transactions
WHEN EXISTS (SELECT 1 FROM merge_excluded_transactions
             WHERE account_id = NEW.account_id AND source = NEW.source AND source_txn_id = NEW.source_txn_id)
BEGIN
    SELECT RAISE(IGNORE);
END;
"#;

const V19: &str = r#"
CREATE TABLE IF NOT EXISTS tracked_recurring_bills (
    key         TEXT PRIMARY KEY,
    category_id INTEGER NOT NULL REFERENCES categories(id) ON DELETE CASCADE
);
"#;

/// Migrations from version N to N+1, indexed by N - 1.
const MIGRATIONS: &[&str] = &[
    V2, V3, V4, V5, V6, V7, V8, V9, V10, V11, V12, V13, V14, V15, V16, V17, V18, V19,
];

const DEFAULT_CATEGORIES: &[(&str, &str, &[&str])] = &[
    (
        "Income",
        "income",
        &[
            "Paycheck",
            "Interest and dividends",
            "Refunds",
            "Other income",
        ],
    ),
    (
        "Transfers",
        "transfer",
        &[
            "Credit card payment",
            "Between accounts",
            "Investment contribution",
        ],
    ),
    (
        "Housing",
        "expense",
        &["Mortgage or rent", "Maintenance", "Property tax"],
    ),
    (
        "Utilities",
        "expense",
        &["Electric and gas", "Water", "Internet and phone"],
    ),
    ("Food", "expense", &["Groceries", "Restaurants", "Coffee"]),
    (
        "Transportation",
        "expense",
        &[
            "Fuel",
            "Car payment",
            "Parking and tolls",
            "Car maintenance",
        ],
    ),
    (
        "Health",
        "expense",
        &["Medical", "Pharmacy", "Health insurance"],
    ),
    (
        "Shopping",
        "expense",
        &["General merchandise", "Clothing", "Home goods"],
    ),
    (
        "Entertainment",
        "expense",
        &["Subscriptions", "Events", "Hobbies"],
    ),
    ("Travel", "expense", &[]),
    ("Insurance", "expense", &[]),
    ("Taxes", "expense", &[]),
    ("Fees and charges", "expense", &[]),
    ("Gifts and donations", "expense", &[]),
    ("Education", "expense", &[]),
    ("Personal care", "expense", &[]),
    ("Other expenses", "expense", &[]),
];

pub fn create(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(V1)?;
    tx.execute(
        "INSERT INTO meta (key, value) VALUES ('schema_version', '1')",
        [],
    )?;
    for (parent, kind, children) in DEFAULT_CATEGORIES {
        tx.execute(
            "INSERT INTO categories (name, kind) VALUES (?1, ?2)",
            params![parent, kind],
        )?;
        let parent_id = tx.last_insert_rowid();
        for child in *children {
            tx.execute(
                "INSERT INTO categories (parent_id, name, kind) VALUES (?1, ?2, ?3)",
                params![parent_id, child, kind],
            )?;
        }
    }
    tx.commit()?;
    migrate(conn)
}

pub fn version(conn: &Connection) -> Result<i64> {
    let text: String = conn.query_row(
        "SELECT value FROM meta WHERE key = 'schema_version'",
        [],
        |r| r.get(0),
    )?;
    text.parse()
        .map_err(|_| Error::Invalid(format!("schema version {text:?} is not a number")))
}

pub fn migrate(conn: &Connection) -> Result<()> {
    migrate_with_cutoff(conn, None, &[])
}

/// The first retained date for one ambiguous opening balance.
#[derive(Debug, Deserialize)]
pub struct LegacyTrimCutoff {
    pub account_id: i64,
    pub opening_date: String,
    pub first_retained: String,
}

pub(crate) fn migrate_with_cutoff(
    conn: &Connection,
    cutoff: Option<&str>,
    openings: &[LegacyTrimCutoff],
) -> Result<()> {
    if let Some(before) = cutoff {
        check_date(before)?;
    }
    let original = version(conn)?;
    if original > VERSION {
        return Err(Error::NewerSchema(original));
    }
    if original < 1 {
        return invalid("The vault has an invalid schema version.");
    }
    let repaired = original >= 18
        && conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM meta WHERE key = ?1)",
            [RETURN_HISTORY_REPAIRED],
            |r| r.get::<_, bool>(0),
        )?;
    if original == VERSION && repaired && cutoff.is_none() {
        return Ok(());
    }
    let tx = conn.unchecked_transaction()?;
    if original >= 18 {
        if !repaired {
            repair_existing_v18_return_history(&tx)?;
        }
        if let Some(before) = cutoff
            && tx.execute("DELETE FROM meta WHERE key = ?1", [returns::LEGACY_REVIEW])? > 0
        {
            returns::apply_legacy_cutoff(&tx, before)?;
        }
    }
    for next in original + 1..=VERSION {
        if next == 17 {
            // V17 could discard positions based on a separately reported balance.
            tx.execute_batch(
                "CREATE TABLE v17_mixed_holdings AS SELECT h.* FROM holdings h
                 WHERE EXISTS (SELECT 1 FROM holdings p WHERE p.account_id = h.account_id
                               AND p.as_of = h.as_of AND p.empty_snapshot != h.empty_snapshot);",
            )?;
        }
        if next == 18 && original < 17 {
            tx.execute_batch(
                "INSERT OR IGNORE INTO holdings SELECT * FROM v17_mixed_holdings;
                 DROP TABLE v17_mixed_holdings;",
            )?;
        }
        if next == 19 {
            let has_biweekly: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM pragma_table_info('income_streams') WHERE name = 'biweekly_anchor')",
                [],
                |r| r.get(0),
            )?;
            if !has_biweekly {
                tx.execute_batch("ALTER TABLE income_streams ADD COLUMN biweekly_anchor TEXT;")?;
            }
        }
        tx.execute_batch(MIGRATIONS[(next - 2) as usize])?;
        if next == 18 {
            repair_v18(&tx, original, cutoff, openings)?;
        }
    }
    tx.execute(
        "UPDATE meta SET value = ?1 WHERE key = 'schema_version'",
        [VERSION.to_string()],
    )?;
    tx.execute(
        "INSERT OR IGNORE INTO meta VALUES (?1, '1')",
        [RETURN_HISTORY_REPAIRED],
    )?;
    tx.commit()?;
    Ok(())
}

fn repair_existing_v18_return_history(conn: &Connection) -> Result<()> {
    let Some(before) = saved_trim_cutoff(conn)? else {
        return Ok(());
    };
    // Wave 23 stored bank-inferred dates under the same key as a real trim.
    // A reported bank balance could replace the opening while the investment floor remained.
    let bank_opening: bool = conn.query_row(
        "SELECT EXISTS (
             SELECT 1 FROM balances b JOIN accounts a ON a.id = b.account_id
             WHERE b.as_of = date(?1, '-1 day') AND b.from_holdings = 0
               AND (b.source = 'opening' OR (
                   a.kind IN ('checking','savings','credit_card','loan','cash','other')
                   AND EXISTS (
                       SELECT 1 FROM accounts i JOIN meta m ON m.key = ?2 || i.id
                       WHERE i.kind IN ('brokerage','retirement') AND m.value = b.as_of
                   )
                   AND NOT EXISTS (SELECT 1 FROM meta WHERE key = ?2 || b.account_id AND value >= b.as_of)
               ))
         )",
        params![before, returns::TRIMMED_FLOWS],
        |r| r.get(0),
    )?;
    let review = if bank_opening {
        "opening"
    } else if returns::latest_trimmed_flow(conn)?.is_some_and(|through| through >= before) {
        "trimmed"
    } else {
        returns::apply_legacy_cutoff(conn, &before)?;
        conn.execute("DELETE FROM meta WHERE key = ?1", [returns::LEGACY_REVIEW])?;
        return Ok(());
    };
    conn.execute(
        "INSERT INTO meta VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value
         WHERE meta.value != 'opening'",
        params![returns::LEGACY_REVIEW, review],
    )?;
    Ok(())
}

fn saved_trim_cutoff(conn: &Connection) -> Result<Option<String>> {
    let cutoff: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            [returns::TRIM_BEFORE],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(before) = &cutoff {
        check_date(before)?;
    }
    Ok(cutoff)
}

fn repair_v18(
    conn: &Connection,
    original: i64,
    cutoff: Option<&str>,
    openings: &[LegacyTrimCutoff],
) -> Result<()> {
    crate::accounts::recompute_holdings_balances(conn, None)?;
    let saved_cutoff = saved_trim_cutoff(conn)?;
    let last_removed = returns::latest_trimmed_flow(conn)?;
    let has_legacy_opening = if original < 17 {
        let has_opening = repair_trimmed_history(
            conn,
            original <= 15,
            [cutoff, saved_cutoff.as_deref()],
            openings,
        )?;
        prune_orphaned_account_references(conn)?;
        has_opening
    } else {
        false
    };
    let latest_cutoff = cutoff.max(saved_cutoff.as_deref());
    // A bank opening gives no assurance about a later investment-only trim.
    if let Some(before) = latest_cutoff
        && last_removed
            .as_deref()
            .is_none_or(|through| through < before)
    {
        returns::apply_legacy_cutoff(conn, before)?;
        conn.execute("DELETE FROM meta WHERE key = ?1", [returns::LEGACY_REVIEW])?;
    } else {
        if original < 17
            && let Some(through) = &last_removed
        {
            returns::set_legacy_return_floor(conn, through)?;
        }
        conn.execute(
            "INSERT OR IGNORE INTO meta SELECT ?1, ?2
             WHERE ?3 OR EXISTS (SELECT 1 FROM accounts WHERE kind IN ('brokerage','retirement'))",
            params![
                returns::LEGACY_REVIEW,
                if has_legacy_opening {
                    "opening"
                } else if last_removed.is_some() {
                    "trimmed"
                } else {
                    "unknown"
                },
                has_legacy_opening,
            ],
        )?;
    }
    Ok(())
}

fn prune_orphaned_account_references(conn: &Connection) -> Result<()> {
    let mut ids = conn.prepare(
        "SELECT CAST(e.key AS INTEGER) FROM meta m, json_each(m.value) e
         WHERE (m.key = 'cost_basis_downloads' OR m.key GLOB 'rmds:*') AND json_valid(m.value)
         UNION
         SELECT p.value ->> '$.account_id' FROM scenarios s, json_each(s.inputs_json, '$.accounts') p
         WHERE json_valid(s.inputs_json) AND p.type = 'object' AND typeof(p.value ->> '$.account_id') = 'integer'
         EXCEPT SELECT id FROM accounts",
    )?;
    let orphan_ids = ids
        .query_map([], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in orphan_ids {
        crate::accounts::reassign_account_references(conn, id, None)?;
    }
    Ok(())
}

fn repair_trimmed_history(
    conn: &Connection,
    before_v16: bool,
    known_cutoffs: [Option<&str>; 2],
    cutoffs: &[LegacyTrimCutoff],
) -> Result<bool> {
    let mut stmt = conn.prepare(
        "SELECT b.account_id, b.as_of, date(b.as_of, '-1 day'), b.balance_cents,
                (SELECT max(t.user_edited) FROM transactions t WHERE t.account_id = b.account_id AND t.date = b.as_of),
                date(b.as_of, '+1 day')
         FROM balances b WHERE b.source = 'opening' AND b.from_holdings = 0 ORDER BY b.as_of, b.account_id",
    )?;
    let openings = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, Option<bool>>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let has_opening = !openings.is_empty();
    for (id, date, previous, closing, day_edited, next_day) in openings {
        // V15 stored the first retained day's closing balance. V16 used the last
        // removed day, but also left inherited V15 openings in place.
        let selected = cutoffs
            .iter()
            .find(|choice| choice.account_id == id && choice.opening_date == date)
            .map(|choice| choice.first_retained.as_str());
        let cutoff = selected.or_else(|| {
            known_cutoffs
                .into_iter()
                .flatten()
                .find(|&before| before == date || before == next_day)
        });
        let old_opening = match cutoff {
            _ if before_v16 => true,
            Some(before) if before == date => true,
            Some(before) if before == next_day => false,
            _ => {
                return Err(Error::LegacyTrimOpening {
                    account_id: id,
                    opening_date: date,
                    next_day,
                });
            }
        };
        if !old_opening {
            continue;
        }
        let prior_report: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM balances WHERE account_id = ?1 AND as_of = ?2 AND source != 'opening')",
            params![id, previous], |r| r.get(0),
        )?;
        conn.execute(
            "DELETE FROM balances WHERE account_id = ?1 AND as_of = ?2",
            params![id, date],
        )?;
        if prior_report {
            continue;
        }
        // Stop at the next observation: a later synthetic opening can represent another trim.
        let (end, balance) = if day_edited == Some(true) {
            conn.query_row(
                "SELECT as_of, balance_cents FROM (
                 SELECT * FROM balances WHERE account_id = ?1 AND as_of > ?2 ORDER BY as_of LIMIT 1
             ) WHERE source != 'opening' AND from_holdings = 0",
                params![id, date],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()?.ok_or_else(|| Error::Invalid(format!(
                    "The opening for account {id} on {date} cannot be reconciled from the retained transactions. \
                 Restore a pre-trim backup, or enter the bank's closing balance for {previous} \
                 in the previous Aureum version and reopen the vault."
                )))?
        } else {
            (date.clone(), closing)
        };
        let activity: i64 = conn.query_row(
            "SELECT coalesce(sum(amount_cents), 0) FROM transactions WHERE account_id = ?1 AND date BETWEEN ?2 AND ?3",
            params![id, date, end], |r| r.get(0),
        )?;
        let opening = balance.checked_sub(activity).ok_or_else(|| {
            Error::Invalid("The reconstructed opening balance exceeds the supported amount.".into())
        })?;
        conn.execute(
            "INSERT INTO balances (account_id, as_of, balance_cents, source) VALUES (?1, ?2, ?3, 'opening')
             ON CONFLICT (account_id, as_of) DO NOTHING",
            params![id, previous, opening],
        )?;
    }
    Ok(has_opening)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrading_v15_preserves_dated_positions_and_basis() -> Result<()> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(V1)?;
        for migration in &MIGRATIONS[..14] {
            conn.execute_batch(migration)?;
        }
        conn.execute_batch(
            "INSERT INTO meta VALUES ('schema_version', '15');
             INSERT INTO accounts (id, name, kind) VALUES (1, 'Brokerage', 'brokerage');
             INSERT INTO holdings (account_id, as_of, symbol, quantity, value_cents, cost_basis_cents, source)
             VALUES (1, '2026-01-31', 'VTI', '1', 10000, 8000, 'ofx'),
                    (1, '2026-02-28', 'VTI', '1', 12000, 8000, 'ofx');",
        )?;
        migrate(&conn)?;
        let latest = conn.query_row(
            "SELECT as_of, value_cents, cost_basis_cents FROM current_holdings WHERE empty_snapshot = 0",
            [], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)),
        )?;
        assert_eq!(latest, ("2026-02-28".into(), 12_000, 8_000));
        assert_eq!(
            conn.query_row("SELECT count(*) FROM holdings", [], |r| r.get::<_, i64>(0))?,
            2
        );
        Ok(())
    }

    #[test]
    fn migrated_ledger_and_payee_lookups_use_range_indexes() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(V1).unwrap();
        for migration in &MIGRATIONS[..11] {
            conn.execute_batch(migration).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO meta VALUES ('schema_version', '12');
             INSERT INTO accounts (name, kind) VALUES ('Test', 'checking');
             INSERT INTO transactions
                 (account_id, date, budget_date, amount_cents, description, merchant,
                  source, source_txn_id, imported_at) VALUES
                 (1, '2026-01-31', '2026-02-01', -300, 'Shop', NULL, 'test', '1', ''),
                 (1, '2026-02-02', NULL, -500, 'Card', 'SHOP', 'test', '2', ''),
                 (1, '2026-01-15', NULL, 100, 'Refund', 'Shop', 'test', '3', '');",
        )
        .unwrap();

        let ledger = "SELECT sum(amount_cents) FROM ledger
                      WHERE date BETWEEN '2026-02-01' AND '2026-02-28'";
        let history = "SELECT (SELECT sum(o.amount_cents) FROM transactions o
                       WHERE o.amount_cents < 0 AND o.date < t.date
                         AND lower(COALESCE(o.merchant, o.description)) =
                             lower(COALESCE(t.merchant, t.description)))
                       FROM transactions t WHERE t.id = 2";
        let total = |sql| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!((total(ledger), total(history)), (-800, -300));
        migrate(&conn).unwrap();
        assert_eq!((total(ledger), total(history)), (-800, -300));
        for (query, search) in [
            (
                ledger,
                "SEARCH t USING INDEX transactions_effective_date (<expr>>? AND <expr><?)",
            ),
            (
                history,
                "SEARCH o USING INDEX transactions_payee_date (<expr>=? AND date<?)",
            ),
        ] {
            let mut stmt = conn
                .prepare(&format!("EXPLAIN QUERY PLAN {query}"))
                .unwrap();
            let plan: Vec<String> = stmt
                .query_map([], |r| r.get(3))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            assert!(plan.iter().any(|line| line.contains(search)), "{plan:#?}");
        }
    }

    #[test]
    fn upgrading_a_renamed_v12_csv_account_leaves_its_original_spelling_unknown() -> Result<()> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(V1)?;
        for migration in &MIGRATIONS[..11] {
            conn.execute_batch(migration)?;
        }
        conn.execute_batch(
            "INSERT INTO meta VALUES ('schema_version', '12');
             INSERT INTO accounts (id, name, kind) VALUES (1, 'Savings A', 'savings');
             INSERT INTO account_sources VALUES ('csv', 'new-savings-a', 1);
             UPDATE accounts SET name = 'Savings-A' WHERE id = 1;",
        )?;
        migrate(&conn)?;
        let mapping = conn.query_row(
            "SELECT account_id, csv_name FROM account_sources WHERE source = 'csv' AND source_account_id = 'new-savings-a'",
            [], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?)),
        )?;
        assert_eq!(mapping, (1, None));
        Ok(())
    }
}
