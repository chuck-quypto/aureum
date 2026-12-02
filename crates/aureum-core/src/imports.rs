use crate::{
    MoneyInput,
    accounts::{Nature, normalize, validate_date},
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const BYTE_LIMIT: usize = 65536;
pub const ROW_LIMIT: usize = 100;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Interval {
    pub start: String,
    pub end: String,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    Supported,
    Unsupported,
    Unknown,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    pub accounts: Capability,
    pub balances: Capability,
    pub transactions: Capability,
    pub holdings: Capability,
    pub prices: Capability,
    pub investment_activity: Capability,
    pub lots: Capability,
    pub pagination: Capability,
    pub revisions: Capability,
    pub removals: Capability,
    pub freshness: Capability,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SourceAccount {
    pub id: String,
    pub name: String,
    pub nature: Nature,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    pub cursor: Option<String>,
    pub next_cursor: Option<String>,
    pub row_count: usize,
    pub sha256: String,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Pagination {
    pub pages: Vec<Page>,
    pub verification: Vec<Page>,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Row {
    pub id: String,
    pub account_id: String,
    pub as_of: Option<String>,
    pub currency: String,
    pub amount: String,
    pub native_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<SourceState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaces: Option<String>,
}
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceState {
    Pending,
    Posted,
    Removed,
}
impl SourceState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Posted => "posted",
            Self::Removed => "removed",
        }
    }
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    pub schema_version: u32,
    pub source_namespace: String,
    pub batch_id: String,
    pub capabilities: Capabilities,
    pub dataset: String,
    pub accounts: Vec<SourceAccount>,
    pub requested: Interval,
    pub observed: Option<Interval>,
    pub collected_at: String,
    pub source_as_of: Option<String>,
    pub row_count: usize,
    pub page_count: usize,
    pub complete: bool,
    pub terminal_cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pagination: Option<Pagination>,
    pub limitations: String,
    pub rows: Vec<Row>,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Mapping {
    pub source_account_id: String,
    pub account_id: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub take_authority: bool,
}
fn is_false(value: &bool) -> bool {
    !*value
}

pub fn identifier(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 120
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
}
fn text(value: &str, limit: usize) -> bool {
    !value.trim().is_empty() && value.len() <= limit && !value.chars().any(char::is_control)
}
fn interval(value: &Interval) -> Result<(), &'static str> {
    validate_date(Some(&value.start))?;
    validate_date(Some(&value.end))?;
    if value.start > value.end {
        return Err("INVALID_SCOPE");
    }
    Ok(())
}
fn timestamp(value: &str) -> Result<(), &'static str> {
    let b = value.as_bytes();
    if b.len() != 20
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
        || b[19] != b'Z'
        || ![11, 12, 14, 15, 17, 18]
            .into_iter()
            .all(|i| b[i].is_ascii_digit())
    {
        return Err("INVALID_COLLECTION_TIME");
    }
    validate_date(Some(&value[..10]))?;
    if &value[11..13] > "23" || &value[14..16] > "59" || &value[17..19] > "59" {
        return Err("INVALID_COLLECTION_TIME");
    }
    Ok(())
}

pub fn parse(payload: &str) -> Result<Batch, &'static str> {
    if payload.len() > BYTE_LIMIT {
        return Err("BATCH_TOO_LARGE");
    }
    let batch: Batch = serde_json::from_str(payload).map_err(|_| "MALFORMED_BATCH")?;
    if !matches!(batch.schema_version, 1 | 2)
        || !matches!(batch.dataset.as_str(), "balances" | "transactions")
        || (batch.schema_version == 1 && batch.dataset != "balances")
        || batch.capabilities.accounts != Capability::Supported
        || (batch.dataset == "balances" && batch.capabilities.balances != Capability::Supported)
        || (batch.dataset == "transactions"
            && batch.capabilities.transactions != Capability::Supported)
    {
        return Err("UNSUPPORTED_BATCH");
    }
    if !identifier(&batch.source_namespace)
        || !identifier(&batch.batch_id)
        || !text(&batch.limitations, 1024)
    {
        return Err("INVALID_BATCH_IDENTITY");
    }
    if batch.accounts.is_empty()
        || batch.accounts.len() > 20
        || batch.rows.len() > ROW_LIMIT
        || batch.row_count != batch.rows.len()
        || !(1..=100).contains(&batch.page_count)
        || !batch.complete
        || batch.terminal_cursor.is_some()
        || (batch.page_count > 1 && batch.pagination.is_none())
    {
        return Err("INCOMPLETE_OR_OVER_LIMIT");
    }
    interval(&batch.requested)?;
    if let Some(pagination) = &batch.pagination {
        if batch.schema_version != 2
            || batch.dataset != "transactions"
            || batch.capabilities.pagination != Capability::Supported
            || pagination.pages.len() != batch.page_count
            || pagination.verification != pagination.pages
        {
            return Err("INVALID_PAGINATION_EVIDENCE");
        }
        let mut expected = None;
        let mut cursors = HashSet::new();
        let mut count = 0usize;
        for (index, page) in pagination.pages.iter().enumerate() {
            if (index > 0 && expected.is_none())
                || page.cursor.as_deref() != expected
                || page.row_count > ROW_LIMIT
                || (page.row_count == 0 && page.next_cursor.is_some())
                || page.sha256.len() != 64
                || !page
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return Err("INVALID_PAGINATION_EVIDENCE");
            }
            if let Some(next) = &page.next_cursor
                && (!text(next, 1024) || !cursors.insert(next))
            {
                return Err("INVALID_PAGINATION_EVIDENCE");
            }
            count += page.row_count;
            expected = page.next_cursor.as_deref();
        }
        if expected.is_some() || count != batch.row_count {
            return Err("INVALID_PAGINATION_EVIDENCE");
        }
    }
    if let Some(observed) = &batch.observed {
        interval(observed)?;
        if observed.start < batch.requested.start || observed.end > batch.requested.end {
            return Err("INVALID_SCOPE");
        }
    }
    timestamp(&batch.collected_at)?;
    if let Some(as_of) = &batch.source_as_of {
        timestamp(as_of)?
    }
    let mut accounts = HashSet::new();
    for a in &batch.accounts {
        if !identifier(&a.id) || !text(&a.name, 120) || !accounts.insert(&a.id) {
            return Err("INVALID_SOURCE_ACCOUNT");
        }
    }
    let mut rows = HashSet::new();
    let mut dates = Vec::new();
    for row in &batch.rows {
        if batch.schema_version == 1
            && (row.revision.is_some() || row.state.is_some() || row.replaces.is_some())
        {
            return Err("UNSUPPORTED_ROW_VERSION");
        }
        if batch.schema_version == 2 {
            if !row.revision.is_some_and(|r| (1..=1000000).contains(&r))
                || row.state.is_none()
                || (row.state == Some(SourceState::Pending) && batch.dataset != "transactions")
                || (row.revision.is_some_and(|r| r > 1)
                    && batch.capabilities.revisions != Capability::Supported)
                || (row.state == Some(SourceState::Removed)
                    && batch.capabilities.removals != Capability::Supported)
            {
                return Err("INVALID_REVISION_EVIDENCE");
            }
            if let Some(replaces) = &row.replaces
                && (!identifier(replaces)
                    || replaces == &row.id
                    || row.state != Some(SourceState::Posted)
                    || batch.dataset != "transactions")
            {
                return Err("INVALID_REPLACEMENT_EVIDENCE");
            }
        }
        if !identifier(&row.id)
            || !rows.insert((&row.account_id, &row.id))
            || row.native_text.as_ref().is_some_and(|s| !text(s, 1024))
        {
            return Err("INVALID_SOURCE_RECORD");
        }
        let account = batch
            .accounts
            .iter()
            .find(|a| a.id == row.account_id)
            .ok_or("INVALID_SOURCE_ACCOUNT")?;
        normalize(
            account.nature,
            MoneyInput {
                currency: row.currency.clone(),
                amount: row.amount.clone(),
            },
        )?;
        validate_date(row.as_of.as_deref())?;
        if let Some(date) = &row.as_of {
            dates.push(date);
        }
    }
    dates.sort();
    match (dates.first(), dates.last(), &batch.observed) {
        (Some(start), Some(end), Some(scope)) if **start == scope.start && **end == scope.end => (),
        (None, None, None) => (),
        _ => return Err("OBSERVED_SCOPE_MISMATCH"),
    }
    Ok(batch)
}
