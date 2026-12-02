//! Normalized rows that every source adapter produces and the vault importer
//! upserts. Adapters (ChatGPT Finance, CSV, OFX, manual, later SimpleFIN)
//! only translate their own format into a [`Batch`].
//!
//! Sign convention: a transaction amount is positive when money comes into
//! the account and negative when it leaves. A balance is what the account is
//! worth to the household, so a credit card or loan balance owed is negative.

use crate::money::Cents;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub mod amazon;
pub mod balances;
mod common;
pub mod coverage;
pub mod csv;
pub mod empower;
pub mod fidelity;
pub mod finance;
pub mod ofx;
pub mod simplefin;

pub use common::ParseError;
pub use coverage::{AccountCoverage, coverage};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountKind {
    Checking,
    Savings,
    CreditCard,
    Brokerage,
    Retirement,
    Loan,
    Property,
    Cash,
    /// Deferred compensation or a pension: a balance that pays out as fixed
    /// income and cannot be invested or rebalanced.
    IncomeStream,
    Other,
}

impl AccountKind {
    pub const ALL: [AccountKind; 10] = [
        AccountKind::Checking,
        AccountKind::Savings,
        AccountKind::CreditCard,
        AccountKind::Brokerage,
        AccountKind::Retirement,
        AccountKind::Loan,
        AccountKind::Property,
        AccountKind::Cash,
        AccountKind::IncomeStream,
        AccountKind::Other,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            AccountKind::Checking => "checking",
            AccountKind::Savings => "savings",
            AccountKind::CreditCard => "credit_card",
            AccountKind::Brokerage => "brokerage",
            AccountKind::Retirement => "retirement",
            AccountKind::Loan => "loan",
            AccountKind::Property => "property",
            AccountKind::Cash => "cash",
            AccountKind::IncomeStream => "income_stream",
            AccountKind::Other => "other",
        }
    }

    pub fn parse(text: &str) -> Option<AccountKind> {
        AccountKind::ALL.into_iter().find(|k| k.as_str() == text)
    }

    pub fn is_liability(self) -> bool {
        matches!(self, AccountKind::CreditCard | AccountKind::Loan)
    }

    pub fn is_investment(self) -> bool {
        matches!(self, AccountKind::Brokerage | AccountKind::Retirement)
    }

    /// Counts in net worth but not in allocation, returns or spendable savings.
    pub fn is_income_stream(self) -> bool {
        self == AccountKind::IncomeStream
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SourceAccount {
    /// The source's own stable id for the account.
    pub source_account_id: String,
    pub name: String,
    #[serde(default)]
    pub institution: Option<String>,
    pub kind: AccountKind,
    /// Last digits shown by the bank, used only to help the owner recognise it.
    #[serde(default)]
    pub mask: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Transaction {
    pub source_account_id: String,
    /// The source's own id for the row. Re-importing the same id updates it.
    pub source_txn_id: String,
    /// ISO date, `YYYY-MM-DD`.
    pub date: String,
    pub amount: Cents,
    pub description: String,
    #[serde(default)]
    pub merchant: Option<String>,
    #[serde(default)]
    pub pending: bool,
    /// The source's own category label, kept for display and rule matching.
    #[serde(default)]
    pub category_hint: Option<String>,
    /// The original source row, kept so a parser fix can be replayed.
    #[serde(default)]
    pub raw: serde_json::Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Balance {
    pub source_account_id: String,
    pub as_of: String,
    pub balance: Cents,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Holding {
    pub source_account_id: String,
    pub as_of: String,
    pub symbol: String,
    #[serde(default)]
    pub name: Option<String>,
    /// Exact decimal text, up to eight fraction digits.
    pub quantity: String,
    /// Exact decimal text per unit, if known.
    #[serde(default)]
    pub price: Option<String>,
    pub value: Cents,
    #[serde(default)]
    pub cost_basis: Option<Cents>,
}

/// An explicit observation of an account's positions, including empty or incomplete lists.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HoldingsSnapshot {
    pub source_account_id: String,
    pub as_of: String,
    pub complete: bool,
}

/// An account total derived from a positions list and its cash balance.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HoldingsValuation {
    pub source_account_id: String,
    pub as_of: String,
    /// If the cash balance is ambiguous, defer valuation even when the positions are usable.
    pub total: Option<Cents>,
}

/// A complete, unfiltered transaction window for a source account.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TransactionWindow {
    pub source_account_id: String,
    pub first_date: String,
    pub last_date: String,
    #[serde(default)]
    pub includes_transfers: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Batch {
    /// `finance`, `csv`, `ofx`, `manual`, `simplefin`, ...
    pub source: String,
    #[serde(default)]
    pub file_name: Option<String>,
    #[serde(default)]
    pub accounts: Vec<SourceAccount>,
    /// Accounts whose source omitted the kind. Their balance sign can depend on the linked account.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub untyped_accounts: BTreeSet<String>,
    #[serde(default)]
    pub transactions: Vec<Transaction>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transaction_windows: Vec<TransactionWindow>,
    #[serde(default)]
    pub balances: Vec<Balance>,
    #[serde(default)]
    pub holdings: Vec<Holding>,
    /// Older normalized batches imply a complete snapshot wherever they supply a holding.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub holdings_snapshots: Vec<HoldingsSnapshot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub holdings_valuations: Vec<HoldingsValuation>,
    /// Things the adapter noticed but did not reject, shown to the owner.
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum InvalidBatch {
    MissingSource,
    UnknownAccount(String),
    BadDate { row: String, date: String },
    EmptyId(String),
    BadQuantity { symbol: String, quantity: String },
    BadAmount { row: String, amount: Cents },
}

/// No household row comes near this ($1 billion). Rejecting larger values
/// keeps every sum the reports take far inside `i64` cents.
pub const MAX_AMOUNT: Cents = Cents(100_000_000_000);

fn sane(amount: Cents) -> bool {
    amount.0.checked_abs().is_some_and(|a| a <= MAX_AMOUNT.0)
}

impl std::fmt::Display for InvalidBatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            InvalidBatch::MissingSource => write!(f, "the batch does not name its source"),
            InvalidBatch::UnknownAccount(id) => {
                write!(
                    f,
                    "a row refers to account {id:?}, which the batch does not list"
                )
            }
            InvalidBatch::BadDate { row, date } => {
                write!(f, "{row} has date {date:?}, expected YYYY-MM-DD")
            }
            InvalidBatch::EmptyId(what) => write!(f, "{what} has an empty id"),
            InvalidBatch::BadQuantity { symbol, quantity } => {
                write!(
                    f,
                    "holding {symbol} has quantity {quantity:?}, expected a decimal"
                )
            }
            InvalidBatch::BadAmount { row, amount } => {
                write!(
                    f,
                    "{row} has amount {amount}, which is beyond any real account (limit {MAX_AMOUNT})"
                )
            }
        }
    }
}

impl std::error::Error for InvalidBatch {}

impl Batch {
    /// Checks the structural rules the importer relies on. Content checks
    /// (duplicates, odd amounts) belong to the adapter, as warnings.
    pub fn validate(&self) -> Result<(), InvalidBatch> {
        if self.source.trim().is_empty() {
            return Err(InvalidBatch::MissingSource);
        }
        let ids: std::collections::HashSet<&str> = self
            .accounts
            .iter()
            .map(|a| a.source_account_id.as_str())
            .collect();
        let known = |id: &str| ids.contains(id);
        for account in &self.accounts {
            if account.source_account_id.trim().is_empty() {
                return Err(InvalidBatch::EmptyId(format!("account {:?}", account.name)));
            }
        }
        for t in &self.transactions {
            if !known(&t.source_account_id) {
                return Err(InvalidBatch::UnknownAccount(t.source_account_id.clone()));
            }
            if t.source_txn_id.trim().is_empty() {
                return Err(InvalidBatch::EmptyId(format!(
                    "transaction on {} for {}",
                    t.date, t.amount
                )));
            }
            if !is_date(&t.date) {
                return Err(InvalidBatch::BadDate {
                    row: format!("transaction {}", t.source_txn_id),
                    date: t.date.clone(),
                });
            }
            if !sane(t.amount) {
                return Err(InvalidBatch::BadAmount {
                    row: format!("transaction on {}", t.date),
                    amount: t.amount,
                });
            }
        }
        for window in &self.transaction_windows {
            if !known(&window.source_account_id) {
                return Err(InvalidBatch::UnknownAccount(
                    window.source_account_id.clone(),
                ));
            }
            for date in [&window.first_date, &window.last_date] {
                if !is_date(date) {
                    return Err(InvalidBatch::BadDate {
                        row: "transaction window".into(),
                        date: date.clone(),
                    });
                }
            }
        }
        for b in &self.balances {
            if !known(&b.source_account_id) {
                return Err(InvalidBatch::UnknownAccount(b.source_account_id.clone()));
            }
            if !is_date(&b.as_of) {
                return Err(InvalidBatch::BadDate {
                    row: format!("balance for {}", b.source_account_id),
                    date: b.as_of.clone(),
                });
            }
            if !sane(b.balance) {
                return Err(InvalidBatch::BadAmount {
                    row: format!("balance on {}", b.as_of),
                    amount: b.balance,
                });
            }
        }
        for h in &self.holdings {
            if !known(&h.source_account_id) {
                return Err(InvalidBatch::UnknownAccount(h.source_account_id.clone()));
            }
            if !is_date(&h.as_of) {
                return Err(InvalidBatch::BadDate {
                    row: format!("holding {}", h.symbol),
                    date: h.as_of.clone(),
                });
            }
            if !is_decimal(&h.quantity) || h.price.as_deref().is_some_and(|p| !is_decimal(p)) {
                return Err(InvalidBatch::BadQuantity {
                    symbol: h.symbol.clone(),
                    quantity: h.quantity.clone(),
                });
            }
            if let Some(amount) = [Some(h.value), h.cost_basis]
                .into_iter()
                .flatten()
                .find(|a| !sane(*a))
            {
                return Err(InvalidBatch::BadAmount {
                    row: format!("holding {}", h.symbol),
                    amount,
                });
            }
        }
        let snapshot_dates = self
            .holdings_snapshots
            .iter()
            .map(|s| (&s.source_account_id, &s.as_of))
            .chain(
                self.holdings_valuations
                    .iter()
                    .map(|v| (&v.source_account_id, &v.as_of)),
            );
        for (source_account_id, as_of) in snapshot_dates {
            if !known(source_account_id) {
                return Err(InvalidBatch::UnknownAccount(source_account_id.clone()));
            }
            if !is_date(as_of) {
                return Err(InvalidBatch::BadDate {
                    row: "holdings snapshot".into(),
                    date: as_of.clone(),
                });
            }
        }
        if let Some(v) = self
            .holdings_valuations
            .iter()
            .find(|v| v.total.is_some_and(|t| !sane(t)))
        {
            return Err(InvalidBatch::BadAmount {
                row: format!("account total on {}", v.as_of),
                amount: v.total.unwrap_or_default(),
            });
        }
        Ok(())
    }
}

/// True for a real calendar date written `YYYY-MM-DD`.
pub fn is_date(text: &str) -> bool {
    crate::accounts::validate_date(Some(text)).is_ok()
}

fn is_decimal(text: &str) -> bool {
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    !whole.is_empty()
        && whole.bytes().all(|b| b.is_ascii_digit())
        && fraction.len() <= 8
        && fraction.bytes().all(|b| b.is_ascii_digit())
        && !unsigned.ends_with('.')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn batch() -> Batch {
        Batch {
            source: "manual".into(),
            accounts: vec![SourceAccount {
                source_account_id: "chk".into(),
                name: "Checking".into(),
                institution: None,
                kind: AccountKind::Checking,
                mask: None,
            }],
            transactions: vec![Transaction {
                source_account_id: "chk".into(),
                source_txn_id: "t1".into(),
                date: "2026-02-28".into(),
                amount: Cents(-1250),
                description: "Coffee".into(),
                merchant: None,
                pending: false,
                category_hint: None,
                raw: serde_json::Value::Null,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn rejects_amounts_no_real_account_holds() {
        let mut b = batch();
        b.transactions[0].amount = Cents(i64::MAX);
        assert!(matches!(b.validate(), Err(InvalidBatch::BadAmount { .. })));
        b.transactions[0].amount = Cents(i64::MIN);
        assert!(matches!(b.validate(), Err(InvalidBatch::BadAmount { .. })));
        b.transactions[0].amount = MAX_AMOUNT;
        assert_eq!(b.validate(), Ok(()));
    }

    #[test]
    fn accepts_a_well_formed_batch() {
        assert_eq!(batch().validate(), Ok(()));
    }

    #[test]
    fn rejects_rows_for_unlisted_accounts_and_bad_dates() {
        let mut b = batch();
        b.transactions[0].source_account_id = "sav".into();
        assert_eq!(
            b.validate(),
            Err(InvalidBatch::UnknownAccount("sav".into()))
        );
        let mut b = batch();
        b.transactions[0].date = "2026-02-30".into();
        assert!(matches!(b.validate(), Err(InvalidBatch::BadDate { .. })));
    }

    #[test]
    fn round_trips_through_json_with_string_amounts() {
        let json = serde_json::to_string(&batch()).unwrap();
        assert!(json.contains("\"amount\":\"-12.50\""));
        assert_eq!(serde_json::from_str::<Batch>(&json).unwrap(), batch());
    }

    #[test]
    fn account_kinds_round_trip() {
        for kind in AccountKind::ALL {
            assert_eq!(AccountKind::parse(kind.as_str()), Some(kind));
        }
        assert!(AccountKind::CreditCard.is_liability());
    }
}
