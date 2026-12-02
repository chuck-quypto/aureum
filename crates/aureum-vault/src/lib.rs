//! Encrypted local storage for Aureum.
//!
//! A [`Vault`] is one SQLCipher database opened once per session with a key
//! derived from the owner's passphrase. Every command after unlock uses the
//! open connection and ordinary SQLite transactions.
//!
//! On disk a vault is a folder holding `aureum.db` (encrypted) and
//! `aureum.key.json` (the non-secret Argon2id salt and cost settings).
//! Backups are copies of both files in `backups/<timestamp>/`.

mod accounts;
mod amazon;
mod backup;
mod budgets;
mod cash_forecast;
mod categories;
mod changes;
mod claude_edits;
mod cost_basis;
mod decum;
mod demo;
mod empower_history;
mod funding;
mod guide;
mod health;
mod import;
mod income_streams;
mod income_watch;
mod investments;
mod january;
mod key;
mod lumpy;
mod overview;
mod planning;
mod profile;
mod recurring_bills;
mod reports;
mod retirement;
mod returns;
mod review;
mod rmds;
mod schema;
pub mod share;
mod starter;
mod suggestions;
mod summary;
mod survivor;
mod tax_packet;
mod tax_year;
mod tiers;
mod transactions;
mod virtuals;

pub use accounts::{
    Account, AccountUpdate, BalanceHistory, BalancePoint, HistoryTrim, MergeChoice, MergeReview,
    MergeTransaction, NewAccount,
};
pub use amazon::{AmazonImport, AmazonMatch, AmazonPart};
pub use backup::{
    BackupInfo, PreparedRestore, check_backup, restore, restore_set_aside, set_aside,
};
pub use budgets::{BudgetLine, BudgetReport, UnbudgetedLine};
pub use cash_forecast::{CashForecast, ForecastDay, ForecastEvent};
pub use categories::{Category, Rule, RuleMatch, RuleRun};
pub use changes::{ChangeItem, WhatChanged};
pub use claude_edits::{
    BudgetChange, BudgetEdit, CategoryChange, ClaudeEdits, EditsBy, EditsPreview,
    ExpectedPaymentChange, ExpectedPaymentEdit, NewCategoryEdit, RuleChange, RuleEdit,
    SetAsideChange, SetAsideEdit, TransactionChange, TransactionEdit,
};
pub use cost_basis::{BasisAccount, BasisEstimate, BasisLink, BasisPreview, InvestmentReport};
pub use decum::{
    DecumFunding, DecumLimits, DecumMonth, DecumProject, DecumTransaction, DecumYear, PlanDecum,
    TwoBudgets,
};
pub use empower_history::{EmpowerAccountPlan, EmpowerChoice};
pub use funding::{Funding, FundingOption};
pub use guide::{GUIDE_STEPS, GuideSummary};
pub use health::{HealthChoice, HealthMerchant, HealthProposal};
pub use import::{AccountCoverage, ImportRecord, ImportSummary};
pub use income_streams::{
    EverydayIncome, IncomeStream, InterestAccount, LooseDeposit, StreamMonth,
};
pub use income_watch::{IncomeWatch, UpcomingIncome, WatchedIncome};
pub use investments::{AllocationReport, AllocationRow, HoldingRow, InvestmentSummary};
pub use investments::{HoldingInput, MixTarget};
pub use january::{DecumSuggestion, Guardrails, JanuaryReview, ReviewLine, ReviewTargets, SoFar};
pub use lumpy::LumpyBill;
pub use overview::{CoverageYear, FlowItem, MoneyFlow, Outlook, SpendingMonth};
pub use planning::{federal_estimate, tax_projection};
pub use profile::{FEATURES, Profile, ProfileStatus};
pub use recurring_bills::{RecurringBill, RecurringBillsWatch};
pub use reports::{CashFlowMonth, CategoryTotal, NetWorthPoint};
pub use retirement::{Household, HouseholdPerson, PlanRecord, PlanTemplate};
pub use returns::{AccountReturns, PerformanceReport, Returns, ValuePoint};
pub use review::{
    CheckedSuggestion, EmpowerHints, MerchantName, ReviewGroup, ReviewQueue, RuleSuggestion,
    TransferMatch, mask_numbers, merchant_key,
};
pub use rmds::{RmdAccount, RmdFigures, RmdPerson, RmdTracker};
pub use schema::LegacyTrimCutoff;
pub use starter::{
    StarterApplied, StarterBudget, StarterIncome, StarterIncomeKind, StarterPreview,
    StarterSelection,
};
pub use suggestions::{MerchantToSuggest, SuggestRun};
pub use summary::{
    HouseholdSummary, SummaryAccount, SummaryMonthly, SummaryNotes, SummaryPerson, SummaryPlan,
    SummaryStream,
};
pub use survivor::{SurvivorScenario, SurvivorView, SurvivorYear};
pub use tax_packet::{
    AgencyPayment, ExpectedForm, PacketFigures, PacketLine, PacketPayment, PacketSpending,
    TaxPacket,
};
pub use tax_year::{Focus, IncomeLine, LifetimeEffect, TaxYear, TaxYearChoice, TaxYearSettings};
pub use tiers::{
    BigTicketCandidate, DEFAULT_BIG_TICKET_THRESHOLD, TierDraft, TierMonth, TierReport,
};
pub use transactions::{NewTransaction, SplitInput};
pub use transactions::{
    Split, TransactionFilter, TransactionPage, TransactionRow, TransactionUpdate,
};
pub use virtuals::{VirtualEntry, VirtualSchedule, VirtualScheduleRow};

use rusqlite::Connection;
use std::fmt::Write;
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

pub const DB_FILE: &str = "aureum.db";
pub const KEY_FILE: &str = "aureum.key.json";
/// Upper bound for a single file handed to an importer.
pub const MAX_INPUT_BYTES: usize = 50 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("No vault exists in this folder yet.")]
    NotFound,
    #[error("A vault already exists in this folder.")]
    AlreadyExists,
    #[error("This vault is in use. Close the other Aureum session and try again.")]
    InUse,
    #[error("That passphrase does not open this vault.")]
    WrongPassphrase,
    #[error("Use a passphrase of at least 12 characters, such as three or four unrelated words.")]
    WeakPassphrase,
    #[error("The passphrase change was interrupted. Unlock again to finish it. {0}")]
    InterruptedPassphraseChange(String),
    #[error(
        "This vault was saved by a newer version of Aureum (schema {0}). Update the app to open it."
    )]
    NewerSchema(i64),
    #[error(
        "The opening balance on {opening_date} for account #{account_id} could come from either legacy trim. Choose the actual cutoff, {opening_date} or {next_day}."
    )]
    LegacyTrimOpening {
        account_id: i64,
        opening_date: String,
        next_day: String,
    },
    #[error("{0}")]
    Invalid(String),
    #[error(
        "An older CSV mapping could refer to this account. To reimport, choose the existing account. For a new account, select “Create a separate account” and preview again."
    )]
    AmbiguousCsvName { new_source_id: String },
    #[error("{0} was not found.")]
    Missing(&'static str),
    #[error("The vault key file is damaged: {0}")]
    KeyFile(String),
    #[error("Database error: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("File error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn invalid<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::Invalid(message.into()))
}

pub struct Vault {
    pub(crate) conn: Connection,
    pub(crate) dir: PathBuf,
    pub(crate) key: Zeroizing<[u8; 32]>,
    merge_review: std::cell::RefCell<Option<accounts::MergeSnapshot>>,
    // Fields drop in order: hold ownership until the connection has closed.
    _ownership: File,
}

/// Exclusive ownership while a local vault is closed or being replaced.
pub struct LocalVault {
    dir: PathBuf,
    ownership: File,
}

fn lock_vault(dir: &Path) -> Result<File> {
    // Keep this file across closes so replacement of the DB or key cannot split the lock.
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("aureum.session.lock"))?;
    match file.try_lock() {
        Ok(()) => {
            backup::recover_interrupted_restore(dir)?;
            Ok(file)
        }
        Err(TryLockError::WouldBlock) => Err(Error::InUse),
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}

impl LocalVault {
    pub fn lock(dir: &Path) -> Result<Self> {
        if !dir.try_exists()? {
            return Err(Error::NotFound);
        }
        Ok(Self {
            dir: dir.to_owned(),
            ownership: lock_vault(dir)?,
        })
    }

    pub fn open(self, passphrase: &str) -> Result<Vault> {
        self.open_legacy(passphrase, None, &[])
    }

    /// Retries the upgrade using the owner's choices for ambiguous opening balances.
    pub fn open_with_trim_cutoff(
        self,
        passphrase: &str,
        cutoffs: &[LegacyTrimCutoff],
    ) -> Result<Vault> {
        self.open_legacy(passphrase, None, cutoffs)
    }

    fn open_legacy(
        self,
        passphrase: &str,
        cutoff: Option<&str>,
        openings: &[LegacyTrimCutoff],
    ) -> Result<Vault> {
        let Self { dir, ownership } = self;
        if !Vault::exists(&dir) {
            return Err(Error::NotFound);
        }
        backup::recover_interrupted_rekey(&dir, passphrase)?;
        let params = key::KeyParams::read(&dir.join(KEY_FILE))?;
        let derived = params.derive(passphrase)?;
        let conn = open_connection(&dir.join(DB_FILE), &derived)?;
        schema::migrate_with_cutoff(&conn, cutoff, openings)?;
        Ok(Vault {
            conn,
            dir,
            key: derived,
            merge_review: Default::default(),
            _ownership: ownership,
        })
    }
}

impl Vault {
    pub fn exists(dir: &Path) -> bool {
        dir.join(DB_FILE).is_file()
    }

    /// Creates a new empty vault in `dir` with the default categories.
    pub fn create(dir: &Path, passphrase: &str) -> Result<Vault> {
        if Vault::exists(dir) {
            return Err(Error::AlreadyExists);
        }
        key::check_strength(passphrase)?;
        std::fs::create_dir_all(dir)?;
        let ownership = lock_vault(dir)?;
        // Another creator may have finished while we prepared the folder.
        if Vault::exists(dir) {
            return Err(Error::AlreadyExists);
        }
        let params = key::KeyParams::generate()?;
        let derived = params.derive(passphrase)?;
        let conn = open_connection(&dir.join(DB_FILE), &derived)?;
        schema::create(&conn)?;
        params.write(&dir.join(KEY_FILE))?;
        Ok(Vault {
            conn,
            dir: dir.to_owned(),
            key: derived,
            merge_review: Default::default(),
            _ownership: ownership,
        })
    }

    /// Opens an existing vault. This is the only place the passphrase is
    /// used during a session.
    pub fn open(dir: &Path, passphrase: &str) -> Result<Vault> {
        LocalVault::lock(dir)?.open(passphrase)
    }

    /// Retries a legacy upgrade with the first date the owner kept when trimming.
    pub fn open_with_trim_cutoff(dir: &Path, passphrase: &str, before: &str) -> Result<Self> {
        LocalVault::lock(dir)?.open_legacy(passphrase, Some(before), &[])
    }

    pub fn verify_passphrase(&self, passphrase: &str) -> Result<()> {
        let key = key::KeyParams::read(&self.dir.join(KEY_FILE))?.derive(passphrase)?;
        check_key(&self.dir.join(DB_FILE), &key)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// A savepoint rather than a transaction, so a change can run inside a
    /// larger all-or-nothing change (edits applied together).
    pub(crate) fn tx(&mut self) -> Result<rusqlite::Savepoint<'_>> {
        Ok(self.conn.savepoint()?)
    }
}

pub(crate) fn key_pragma(key: &[u8; 32]) -> Zeroizing<String> {
    let mut hex = Zeroizing::new(String::with_capacity(67));
    hex.push_str("x'");
    for b in key {
        write!(hex, "{b:02x}").expect("writing to a String cannot fail");
    }
    hex.push('\'');
    hex
}

fn apply_key(conn: &Connection, key: &[u8; 32]) -> Result<()> {
    // Inline so SQLCipher sees a raw key literal; pragma_update would quote it as a passphrase.
    conn.execute_batch(&Zeroizing::new(format!(
        "PRAGMA key = \"{}\";",
        key_pragma(key).as_str()
    )))?;
    // A wrong key surfaces on the first read.
    match conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
        r.get::<_, i64>(0)
    }) {
        Ok(_) => Ok(()),
        Err(rusqlite::Error::SqliteFailure(e, _))
            if e.code == rusqlite::ErrorCode::NotADatabase =>
        {
            Err(Error::WrongPassphrase)
        }
        Err(e) => Err(e.into()),
    }
}

/// Checks that `key` opens the database at `path` without changing the file.
pub(crate) fn check_key(path: &Path, key: &[u8; 32]) -> Result<()> {
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    apply_key(&conn, key)
}

pub(crate) fn open_connection(path: &Path, key: &[u8; 32]) -> Result<Connection> {
    let conn = Connection::open(path)?;
    apply_key(&conn, key)?;
    let configure = || -> rusqlite::Result<()> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")
    };
    match configure() {
        Err(rusqlite::Error::SqliteFailure(e, _))
            if e.code == rusqlite::ErrorCode::NotADatabase =>
        {
            Err(Error::WrongPassphrase)
        }
        other => {
            other?;
            Ok(conn)
        }
    }
}

/// Today's UTC date as `YYYY-MM-DD`.
pub fn today() -> String {
    now_utc()[..10].to_owned()
}

/// Current UTC time as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn now_utc() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Days since 1970-01-01 to a proleptic Gregorian date (Howard Hinnant's algorithm).
pub(crate) fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub(crate) fn date_from_days(day: i64) -> String {
    let (y, m, d) = civil_from_days(day);
    format!("{y:04}-{m:02}-{d:02}")
}

/// `YYYY-MM` validation.
pub(crate) fn check_month(month: &str) -> Result<()> {
    if aureum_core::ingest::is_date(&format!("{month}-01")) && month.len() == 7 {
        Ok(())
    } else {
        invalid(format!("{month:?} is not a month; use YYYY-MM."))
    }
}

pub(crate) fn check_date(date: &str) -> Result<()> {
    if aureum_core::ingest::is_date(date) {
        Ok(())
    } else {
        invalid(format!("{date:?} is not a date; use YYYY-MM-DD."))
    }
}

/// The month after `YYYY-MM`.
pub(crate) fn next_month(month: &str) -> String {
    let y: i32 = month[..4].parse().unwrap_or(1970);
    let m: u32 = month[5..7].parse().unwrap_or(1);
    if m == 12 {
        format!("{:04}-01", y + 1)
    } else {
        format!("{y:04}-{:02}", m + 1)
    }
}

/// The month before `YYYY-MM`.
pub(crate) fn previous_month(month: &str) -> String {
    let y: i32 = month[..4].parse().unwrap_or(1970);
    let m: u32 = month[5..7].parse().unwrap_or(1);
    if m == 1 {
        format!("{:04}-12", y - 1)
    } else {
        format!("{y:04}-{:02}", m - 1)
    }
}

/// Last day of `YYYY-MM` as `YYYY-MM-DD`.
pub fn month_end(month: &str) -> String {
    let y: i32 = month[..4].parse().unwrap_or(1970);
    let m: u32 = month[5..7].parse().unwrap_or(1);
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days = [
        31,
        if leap { 29 } else { 28 },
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
    ];
    format!("{month}-{:02}", days[(m - 1) as usize])
}

/// The day `day` falls on in `month`, clamped to the month's last day.
pub(crate) fn due_in(month: &str, day: i64) -> String {
    let last: i64 = month_end(month)[8..].parse().unwrap_or(28);
    format!("{month}-{:02}", day.min(last))
}

#[cfg(test)]
mod storage_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_helpers() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_512), (2026, 2, 28));
        assert_eq!(next_month("2026-12"), "2027-01");
        assert_eq!(previous_month("2027-01"), "2026-12");
        assert_eq!(month_end("2028-02"), "2028-02-29");
        assert!(check_month("2026-13").is_err());
        assert_eq!(now_utc().len(), 20);
    }
}
