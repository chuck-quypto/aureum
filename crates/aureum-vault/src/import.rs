//! The one importer every adapter feeds.
//!
//! - Transactions upsert on `(source, account, source_txn_id)`. An existing
//!   row the owner has not corrected gets date, amount, description and
//!   pending updated; category, note, merchant and splits are never touched.
//! - A complete import replaces pending rows omitted within an account's
//!   imported date range.
//! - Nothing else is deleted.
//! - Rules run over newly added rows.

use crate::{Error, Result, Vault, accounts::guess_tax, categories, review};
use aureum_core::{
    Cents,
    ingest::{
        AccountKind, Batch, Holding, SourceAccount, Transaction, TransactionWindow, csv, finance,
        ofx, simplefin,
    },
};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap, HashSet, btree_map::Entry},
};

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct AccountCoverage {
    pub account_id: i64,
    pub account: String,
    pub first_date: Option<String>,
    pub last_date: Option<String>,
    pub transactions: i64,
    /// Stretches of more than 14 days with no transactions, as (last date before, first date after).
    pub gaps: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ImportSummary {
    /// `None` for a preview.
    pub import_id: Option<i64>,
    pub added: i64,
    pub updated: i64,
    pub skipped: i64,
    pub pending_replaced: i64,
    pub balances: i64,
    pub holdings: i64,
    pub new_accounts: Vec<String>,
    pub categorized_by_rules: i64,
    /// Pairs of transactions recognized as transfers between accounts.
    pub transfers_matched: i64,
    /// New transactions placed by the bundled merchant list.
    pub categorized_by_merchant_list: i64,
    /// Transactions placed by stored or new category suggestions.
    pub categorized_by_suggester: i64,
    /// Deposits placed as an expected income payment.
    pub income_streams_matched: i64,
    pub warnings: Vec<String>,
    pub coverage: Vec<AccountCoverage>,
    /// SimpleFIN accounts whose data was deferred until their legacy links can be resolved.
    #[serde(skip)]
    pub deferred_accounts: HashSet<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ImportRecord {
    pub id: i64,
    pub source: String,
    pub file_name: Option<String>,
    pub imported_at: String,
    pub added: i64,
    pub updated: i64,
    pub skipped: i64,
    pub warnings: Vec<String>,
}

const GAP_DAYS: i64 = 14;
const FINANCE_KIND: &str = "finance_account_kind:";
pub(crate) const OFX_ESTIMATE: &str = "ofx estimate";
pub(crate) const OFX_LEDGER: &str = "ofx ledger";

struct StoredTransaction {
    id: i64,
    date: String,
    amount: i64,
    description: String,
    pending: bool,
    user_edited: bool,
    raw: Option<String>,
    category: Option<String>,
}

pub(crate) fn clear_finance_placeholder(conn: &rusqlite::Connection, id: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM meta WHERE key GLOB ?1 AND value IN (?2, ?3)",
        params![
            format!("{FINANCE_KIND}*"),
            format!("untyped:{id}"),
            format!("untyped:owner-tax:{id}")
        ],
    )?;
    Ok(())
}

pub(crate) fn legacy_csv_id(name: &str) -> String {
    let slug: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    format!("new-{slug}")
}

pub(crate) fn remember_csv_name(
    conn: &rusqlite::Connection,
    id: i64,
    name: &str,
    owner_selected: bool,
) -> Result<()> {
    conn.execute(
        "INSERT INTO account_sources (source, source_account_id, account_id)
         SELECT s.source, 'name:' || ?3, s.account_id FROM account_sources s JOIN accounts a ON a.id = s.account_id
         WHERE s.source = 'csv' AND s.source_account_id = ?1 AND s.account_id = ?2
           AND (?4 OR (a.name = ?3 AND (s.csv_name IS NULL OR s.csv_name = ?3)))
         ON CONFLICT (source, source_account_id) DO NOTHING",
        params![legacy_csv_id(name), id, name, owner_selected],
    )?;
    Ok(())
}

impl Vault {
    /// A legacy slug can be shared by several exact names. Only the owner can resolve a missing spelling.
    pub fn csv_source_id_for_name(&self, name: &str) -> Result<String> {
        let name = name.trim();
        let exact = format!("name:{name}");
        let legacy = legacy_csv_id(name);
        let mapped: Option<(String, String, Option<String>)> = self
            .conn
            .query_row(
                "SELECT s.source_account_id, a.name, s.csv_name FROM account_sources s JOIN accounts a ON a.id = s.account_id
                 WHERE s.source = ?1 AND s.source_account_id IN (?2, ?3)
                 ORDER BY (s.source_account_id = ?2) DESC LIMIT 1",
                params![csv::SOURCE, exact, legacy],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if let Some((key, display, original)) = mapped
            && key == legacy
        {
            if legacy_csv_id(&display) == legacy {
                if original.as_deref().unwrap_or(&display) == name {
                    return Ok(legacy);
                }
                if original.as_deref() == Some(&display) {
                    return Ok(exact);
                }
            }
            return Err(Error::AmbiguousCsvName {
                new_source_id: exact,
            });
        }
        Ok(exact)
    }

    /// Shows what importing `batch` would do without changing anything.
    pub fn preview_import(&mut self, batch: &Batch) -> Result<ImportSummary> {
        self.import_batch(batch, None, false)
    }

    pub fn import(&mut self, batch: &Batch) -> Result<ImportSummary> {
        self.import_batch(batch, None, true)
    }

    /// An explicit CSV account choice and its rows share the same commit or preview rollback.
    pub fn import_batch(
        &mut self,
        batch: &Batch,
        csv_account: Option<(i64, Option<&str>)>,
        apply: bool,
    ) -> Result<ImportSummary> {
        self.import_with_target(batch, csv_account, None, apply)
    }

    /// Resolve an OFX card for this import without creating an automatic match for future files.
    pub fn import_ofx_card(
        &mut self,
        batch: &Batch,
        id: i64,
        apply: bool,
    ) -> Result<ImportSummary> {
        let [card] = batch.accounts.as_slice() else {
            return crate::invalid(
                "Choose an account only for a file with one OFX card statement.",
            );
        };
        if batch.source != ofx::SOURCE
            || card.kind.as_str() != "credit_card"
            || ofx::card_legacy_id(&card.source_account_id).is_none()
        {
            return crate::invalid(
                "Choose an account only for a file with one OFX card statement.",
            );
        }
        let account = self.account(id)?;
        if account.kind != "credit_card"
            || account
                .mask
                .as_ref()
                .is_some_and(|mask| Some(mask) != card.mask.as_ref())
        {
            return crate::invalid(
                "Choose a credit card with the same last digits as the statement.",
            );
        }
        self.import_with_target(batch, None, Some(id), apply)
    }

    fn import_with_target(
        &mut self,
        batch: &Batch,
        csv_account: Option<(i64, Option<&str>)>,
        ofx_card: Option<i64>,
        apply: bool,
    ) -> Result<ImportSummary> {
        let mut tx = self.tx()?;
        if let Some((id, name)) = csv_account {
            crate::accounts::link_source(&tx, csv::SOURCE, &format!("aureum-{id}"), id)?;
            if let Some(name) = name.map(str::trim).filter(|name| !name.is_empty()) {
                remember_csv_name(&tx, id, name, true)?;
            }
        }
        let mut summary = run_with_card(&tx, batch, None, ofx_card)?;
        if apply {
            tx.commit()?;
        } else {
            summary.import_id = None;
            tx.rollback()?;
        }
        Ok(summary)
    }

    pub fn import_simplefin(
        &mut self,
        response: &simplefin::AccountResponse,
    ) -> Result<ImportSummary> {
        let tx = self.tx()?;
        // Older imports keyed SimpleFIN accounts by the bare account ID. Move
        // that link to the connection-scoped key whenever this reply makes the
        // match unambiguous, whatever the owner has renamed the account to.
        let scoped_ids: HashSet<_> = tx
            .prepare(
                "SELECT source_account_id FROM account_sources
                 WHERE source = ?1 AND substr(source_account_id, 1, 1) = ' '",
            )?
            .query_map([simplefin::SOURCE], |r| {
                Ok(simplefin::legacy_account_id(&r.get::<_, String>(0)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect();
        for account in &response.batch.accounts {
            let scoped = &account.source_account_id;
            let Some(legacy) = response.unique_legacy_id(scoped) else {
                continue;
            };
            // A previously seen scope can make a later partial response ambiguous.
            if !scoped_ids.contains(&legacy) {
                tx.execute(
                    "UPDATE account_sources SET source_account_id = ?1
                     WHERE source = ?2 AND source_account_id = ?3",
                    params![scoped, simplefin::SOURCE, legacy],
                )?;
            }
        }
        let summary = run(&tx, &response.batch, Some(response))?;
        tx.commit()?;
        Ok(summary)
    }

    pub fn imports(&self) -> Result<Vec<ImportRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, source, file_name, imported_at, added, updated, skipped, warnings
             FROM imports ORDER BY id DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(ImportRecord {
                id: r.get(0)?,
                source: r.get(1)?,
                file_name: r.get(2)?,
                imported_at: r.get(3)?,
                added: r.get(4)?,
                updated: r.get(5)?,
                skipped: r.get(6)?,
                warnings: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default(),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Coverage for every account with transactions.
    pub fn coverage(&self) -> Result<Vec<AccountCoverage>> {
        let ids: Vec<i64> = self
            .conn
            .prepare("SELECT id FROM accounts ORDER BY name")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        ids.into_iter()
            .map(|id| coverage_for(&self.conn, id))
            .collect()
    }
}

fn resolve_ofx_card(
    tx: &rusqlite::Connection,
    card: &SourceAccount,
    existing: Option<i64>,
    legacy: &str,
    has_issuer: bool,
) -> Result<Option<i64>> {
    let choose = "Choose the account for this OFX card and preview again.";
    if existing.is_some() {
        return Ok(existing);
    }
    if !has_issuer {
        return crate::invalid(choose);
    }
    let possible: i64 = tx.query_row(
        "SELECT count(*) FROM accounts WHERE kind = 'credit_card' AND mask = ?1
          AND trim(institution) = trim(?2) COLLATE NOCASE",
        params![card.mask, card.institution],
        |row| row.get(0),
    )?;
    if possible > 1 {
        return crate::invalid(choose);
    }

    let previous: Option<(i64, Option<String>)> = tx.query_row(
        "SELECT a.id, a.institution FROM account_sources s JOIN accounts a ON a.id = s.account_id
          WHERE s.source = ?1 AND s.source_account_id = ?2 AND a.kind = 'credit_card'",
        params![ofx::SOURCE, legacy], |row| Ok((row.get(0)?, row.get(1)?)),
    ).optional()?;
    if let Some((id, issuer)) = previous {
        match (card.institution.as_deref(), issuer.as_deref()) {
            (Some(incoming), Some(known)) if incoming.trim().eq_ignore_ascii_case(known.trim()) => {
                // A second issuer may use the same label. Only one scoped key can claim an old link.
                let already_scoped: bool = tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM account_sources
                     WHERE source = ?1 AND account_id = ?2 AND source_account_id LIKE ' card %')",
                    params![ofx::SOURCE, id],
                    |row| row.get(0),
                )?;
                if already_scoped {
                    return crate::invalid(choose);
                }
                crate::accounts::link_source(tx, ofx::SOURCE, &card.source_account_id, id)?;
                return Ok(Some(id));
            }
            (Some(_), Some(known)) if !known.trim().is_empty() => {}
            _ => return crate::invalid(choose),
        }
    }
    if possible > 0 {
        return crate::invalid(choose);
    }
    Ok(None)
}

pub(crate) fn run(
    tx: &rusqlite::Connection,
    batch: &Batch,
    simplefin: Option<&simplefin::AccountResponse>,
) -> Result<ImportSummary> {
    run_with_card(tx, batch, simplefin, None)
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Valuation {
    #[default]
    Positions,
    Estimate(Cents),
    Deferred,
}

#[derive(Default)]
struct ImportPortfolio<'a> {
    rows: Vec<&'a Holding>,
    observations: usize,
    incomplete: bool,
    valuation: Valuation,
}

fn mapped_portfolios<'a>(
    batch: &'a Batch,
    account_ids: &HashMap<&str, i64>,
    missing_accounts: &HashSet<i64>,
    disputed_dates: &mut HashSet<(i64, &'a str)>,
    warnings: &mut Vec<String>,
) -> BTreeMap<(i64, &'a str), ImportPortfolio<'a>> {
    let ofx = batch.source.trim() == ofx::SOURCE;
    let mut portfolios = BTreeMap::<_, ImportPortfolio>::new();
    for s in &batch.holdings_snapshots {
        let p = portfolios
            .entry((s.source_account_id.as_str(), s.as_of.as_str()))
            .or_default();
        p.observations += 1;
        p.incomplete |= !s.complete;
        if ofx && p.observations == 2 {
            // Older normalized OFX batches lost the boundary between these statements.
            p.incomplete = true;
            warnings.push("Repeated OFX portfolios have no statement boundaries. Re-import the original statements.".into());
        }
    }
    for h in &batch.holdings {
        portfolios
            .entry((h.source_account_id.as_str(), h.as_of.as_str()))
            .or_default()
            .rows
            .push(h);
    }
    for v in &batch.holdings_valuations {
        if let Some(p) = portfolios.get_mut(&(v.source_account_id.as_str(), v.as_of.as_str())) {
            p.valuation = match v.total {
                Some(total) if p.observations == 1 && p.valuation == Valuation::Positions => {
                    Valuation::Estimate(total)
                }
                _ => Valuation::Deferred,
            };
        }
    }
    let mut mapped = BTreeMap::new();
    for ((alias, date), portfolio) in portfolios {
        let Some(&id) = account_ids.get(alias) else {
            continue;
        };
        if ofx && portfolio.observations > 1 {
            disputed_dates.insert((id, date));
        }
        match mapped.entry((id, date)) {
            Entry::Vacant(entry) => {
                entry.insert(portfolio);
            }
            Entry::Occupied(mut entry) => {
                let existing = entry.get_mut();
                if ofx {
                    if (existing.incomplete
                        || portfolio.incomplete
                        || existing.valuation != portfolio.valuation
                        || !ofx::same_positions(
                            existing.rows.iter().copied(),
                            portfolio.rows.iter().copied(),
                        ))
                        && disputed_dates.insert((id, date))
                    {
                        warnings.push(format!("Mapped OFX statements reported incomplete or conflicting portfolios for account #{id} on {date}. The previous snapshot was kept."));
                    }
                } else {
                    existing.incomplete |= portfolio.incomplete;
                    existing.rows.extend(portfolio.rows);
                    if portfolio.valuation != Valuation::Positions
                        || existing.valuation != Valuation::Positions
                    {
                        existing.valuation = Valuation::Deferred;
                    }
                }
            }
        }
    }
    if ofx {
        let mut ledgers = HashMap::new();
        for b in &batch.balances {
            if let Some(&id) = account_ids.get(b.source_account_id.as_str()) {
                let key = (id, b.as_of.as_str());
                if ledgers
                    .insert(key, b.balance)
                    .is_some_and(|other| other != b.balance)
                    && disputed_dates.insert(key)
                {
                    warnings.push(format!("OFX statements reported conflicting ledger balances for account #{id} on {}. The previous snapshot was kept.", b.as_of));
                }
            }
        }
    }
    mapped.retain(|key, p| {
        if p.incomplete || missing_accounts.contains(&key.0) || disputed_dates.contains(key) {
            return false;
        }
        let mut symbols = HashSet::new();
        if p.rows.iter().any(|h| !symbols.insert(h.symbol.trim())) {
            warnings.push("A holdings snapshot had an ambiguous repeated symbol. Its previous positions were kept.".into());
            return false;
        }
        true
    });
    mapped
}

fn run_with_card(
    tx: &rusqlite::Connection,
    batch: &Batch,
    simplefin: Option<&simplefin::AccountResponse>,
    ofx_card: Option<i64>,
) -> Result<ImportSummary> {
    batch
        .validate()
        .map_err(|e| Error::Invalid(format!("The import was not accepted: {e}.")))?;
    let source = batch.source.trim();
    let now = crate::now_utc();
    tx.execute(
        "INSERT INTO imports (source, file_name, imported_at, added, updated, skipped, warnings)
         VALUES (?1, ?2, ?3, 0, 0, 0, '[]')",
        params![source, batch.file_name, now],
    )?;
    let import_id = tx.last_insert_rowid();
    let mut summary = ImportSummary {
        import_id: Some(import_id),
        added: 0,
        updated: 0,
        skipped: 0,
        pending_replaced: 0,
        balances: 0,
        holdings: 0,
        new_accounts: Vec::new(),
        categorized_by_rules: 0,
        transfers_matched: 0,
        categorized_by_merchant_list: 0,
        categorized_by_suggester: 0,
        income_streams_matched: 0,
        warnings: batch.warnings.clone(),
        coverage: Vec::new(),
        deferred_accounts: HashSet::new(),
    };

    // Map source accounts to Aureum accounts, creating any that are new.
    let mut account_ids: HashMap<&str, i64> = HashMap::new();
    for a in &batch.accounts {
        if let Some(id) = ofx_card {
            account_ids.insert(a.source_account_id.as_str(), id);
            continue;
        }
        let mut existing: Option<(i64, bool)> = tx
            .query_row(
                "SELECT account_id, csv_name IS NULL FROM account_sources WHERE source = ?1 AND source_account_id = ?2",
                params![source, a.source_account_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if source == ofx::SOURCE
            && let Some((legacy, has_issuer)) = ofx::card_legacy_id(&a.source_account_id)
        {
            existing = resolve_ofx_card(tx, a, existing.map(|(id, _)| id), &legacy, has_issuer)?
                .map(|id| (id, false));
        }
        if existing.is_none()
            && let Some(legacy) = simplefin
                .and_then(|response| response.legacy_accounts_to_defer.get(&a.source_account_id))
            && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM account_sources s JOIN accounts a ON a.id = s.account_id
                 WHERE s.source = ?1 AND s.source_account_id = ?2 AND a.institution = ?3 AND a.name = ?4)",
                params![source, legacy, a.institution, a.name],
                |row| row.get::<_, bool>(0),
            )?
        {
            summary.deferred_accounts.insert(a.source_account_id.clone());
            continue;
        }
        let id = match existing {
            Some((id, _)) => id,
            None => {
                let name = if a.name.trim().is_empty() {
                    format!("{} account", a.kind.as_str())
                } else {
                    a.name.trim().to_owned()
                };
                tx.execute(
                    "INSERT INTO accounts (name, kind, institution, mask, tax_treatment)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        name,
                        a.kind.as_str(),
                        a.institution,
                        a.mask,
                        guess_tax(a.kind, &name)
                    ],
                )?;
                let id = tx.last_insert_rowid();
                tx.execute(
                    "INSERT INTO account_sources (source, source_account_id, account_id) VALUES (?1, ?2, ?3)",
                    params![source, a.source_account_id, id],
                )?;
                summary.new_accounts.push(name);
                id
            }
        };
        if source == finance::SOURCE {
            let key = format!("{FINANCE_KIND}{}", a.source_account_id);
            let placeholder = format!("untyped:{id}");
            if batch.untyped_accounts.contains(&a.source_account_id) {
                if existing.is_none() {
                    tx.execute(
                        "INSERT OR IGNORE INTO meta VALUES (?1, ?2)",
                        params![key, placeholder],
                    )?;
                    // A tax-only edit may explicitly select the current default, even after reopening.
                    tx.execute_batch(
                        "CREATE TRIGGER IF NOT EXISTS finance_placeholder_tax_choice
                         AFTER UPDATE OF tax_treatment ON accounts BEGIN
                            UPDATE meta SET value = 'untyped:owner-tax:' || NEW.id
                            WHERE value = 'untyped:' || NEW.id AND key IN (
                                SELECT 'finance_account_kind:' || source_account_id FROM account_sources
                                WHERE source = 'finance' AND account_id = NEW.id);
                         END;",
                    )?;
                }
            } else if a.kind != AccountKind::Other {
                let previous = tx
                    .query_row(
                        "SELECT a.kind, a.name, a.tax_treatment, m.value = ?3
                     FROM accounts a JOIN meta m ON m.key = ?2 WHERE a.id = ?1
                     AND m.value IN (?3, ?4)",
                        params![id, key, placeholder, format!("untyped:owner-tax:{id}")],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, bool>(3)?,
                            ))
                        },
                    )
                    .optional()?;
                if let Some((kind, name, tax, auto_tax)) = previous
                    && let Some(kind) = AccountKind::parse(&kind)
                {
                    let tax = if auto_tax && tax == guess_tax(kind, &name) {
                        guess_tax(a.kind, &a.name)
                    } else {
                        &tax
                    };
                    tx.execute(
                        "UPDATE accounts SET kind = ?1, tax_treatment = ?2 WHERE id = ?3",
                        params![a.kind.as_str(), tax, id],
                    )?;
                    if a.kind.is_investment() && !kind.is_investment() {
                        crate::returns::inherit_trim_on_reclassification(tx, id)?;
                    }
                }
                tx.execute(
                    "INSERT INTO meta VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                    params![key, a.kind.as_str()],
                )?;
            }
        }
        if source == csv::SOURCE
            && existing.is_none_or(|(_, unknown)| unknown)
            && a.source_account_id == legacy_csv_id(a.name.trim())
        {
            // With prior CSV imports, a legacy label confirms only this spelling. Other
            // spellings remain ambiguous even if the owner has since trimmed the transactions.
            let recorded = tx.execute(
                "UPDATE account_sources SET csv_name = ?2 WHERE source = 'csv' AND source_account_id = ?1
                 AND (?3 OR NOT EXISTS (SELECT 1 FROM imports WHERE source = 'csv' AND id < ?4))",
                params![a.source_account_id, a.name.trim(), existing.is_none(), import_id],
            )?;
            if existing.is_none() || recorded == 0 {
                remember_csv_name(tx, id, a.name.trim(), false)?;
            }
        }
        account_ids.insert(a.source_account_id.as_str(), id);
    }
    if !summary.deferred_accounts.is_empty() {
        summary.warnings.push(
            "SimpleFIN deferred updates to accounts whose legacy links need a complete sync."
                .into(),
        );
    }

    // An incomplete alias on a merged account can still own pending rows.
    let mut incomplete_accounts = HashSet::new();
    let mut missing_holdings_accounts = HashSet::new();
    if let Some(response) = simplefin {
        let mut stmt = tx.prepare(
            "SELECT source_account_id, account_id FROM account_sources WHERE source = ?1",
        )?;
        let mappings = stmt.query_map([source], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?;
        for mapping in mappings {
            let (key, account_id) = mapping?;
            if !response.confirms_unlinked(&key) {
                if !response.complete_accounts.contains(&key) {
                    incomplete_accounts.insert(account_id);
                }
                if !account_ids.contains_key(key.as_str()) {
                    missing_holdings_accounts.insert(account_id);
                }
            }
        }
    }

    // An ignored duplicate cannot extend the date range used to delete pending rows.
    let mut seen = HashMap::<_, usize>::new();
    let mut duplicates = 0;
    let mut transactions = Vec::<(i64, Cow<Transaction>)>::new();
    for t in &batch.transactions {
        let Some(&id) = account_ids.get(t.source_account_id.as_str()) else {
            continue;
        };
        let identity = (id, t.source_txn_id.as_str());
        if let Some(&index) = seen.get(&identity) {
            duplicates += 1;
            let saved = &mut transactions[index].1;
            if source == finance::SOURCE {
                finance::merge_duplicate(saved.to_mut(), t.clone());
            } else if saved.pending && !t.pending {
                *saved = Cow::Borrowed(t);
            }
        } else {
            seen.insert(identity, transactions.len());
            transactions.push((id, Cow::Borrowed(t)));
        }
    }
    summary.skipped += (batch.transactions.len() - transactions.len()) as i64;

    let mut finance_windows = HashMap::<&str, Vec<&TransactionWindow>>::new();
    let mut finance_aliases = HashMap::<i64, Vec<String>>::new();
    if source == finance::SOURCE && !batch.transaction_windows.is_empty() {
        for window in &batch.transaction_windows {
            finance_windows
                .entry(&window.source_account_id)
                .or_default()
                .push(window);
        }
        let mut stmt = tx.prepare(
            "SELECT account_id, source_account_id FROM account_sources WHERE source = ?1",
        )?;
        let aliases = stmt.query_map([source], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?;
        for alias in aliases {
            let (id, key) = alias?;
            finance_aliases.entry(id).or_default().push(key);
        }
    }

    // Replace pending rows the batch no longer has, inside each account's imported range.
    let mut ranges: BTreeMap<i64, (&str, &str)> = BTreeMap::new();
    for (id, t) in &transactions {
        let date = t.date.as_str();
        let (first, last) = ranges.entry(*id).or_insert((date, date));
        *first = (*first).min(date);
        *last = (*last).max(date);
    }
    for (account_id, (first, last)) in &ranges {
        let aliases = finance_aliases.get(account_id);
        if incomplete_accounts.contains(account_id)
            || (source == simplefin::SOURCE && simplefin.is_none())
            || (source == finance::SOURCE && aliases.is_none())
        {
            continue;
        }
        let mut stmt = tx.prepare(
            "SELECT t.id, t.source_txn_id, t.date, t.raw_json, t.source_category,
                    COALESCE(c.kind = 'transfer', 0)
             FROM transactions t LEFT JOIN categories c ON c.id = t.category_id
             WHERE t.source = ?1 AND t.account_id = ?2 AND t.pending = 1
               AND t.date BETWEEN ?3 AND ?4",
        )?;
        let stale: Vec<i64> = stmt
            .query_map(params![source, account_id, first, last], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, bool>(5)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter(|(_, sid, date, raw, category, marked_transfer)| {
                !seen.contains_key(&(*account_id, sid.as_str()))
                    && aliases.is_none_or(|keys| {
                        let transfer = *marked_transfer
                            || finance::is_transfer(
                                raw.as_deref()
                                    .and_then(|raw| serde_json::from_str(raw).ok())
                                    .as_ref(),
                                category.as_deref(),
                            );
                        keys.iter().all(|key| {
                            finance_windows.get(key.as_str()).is_some_and(|windows| {
                                windows.iter().any(|window| {
                                    (!transfer || window.includes_transfers)
                                        && window.first_date <= *date
                                        && *date <= window.last_date
                                })
                            })
                        })
                    })
            })
            .map(|(id, ..)| id)
            .collect();
        for id in stale {
            tx.execute("DELETE FROM transactions WHERE id = ?1", [id])?;
            summary.pending_replaced += 1;
        }
    }

    // Upsert transactions.
    for (account_id, t) in &transactions {
        let mut raw = if t.raw.is_null() {
            None
        } else {
            Some(t.raw.to_string())
        };
        let description = t.description.trim();
        let existing = tx
            .query_row(
                "SELECT id, date, amount_cents, description, pending, user_edited,
                        CASE WHEN source = 'finance' THEN raw_json END, source_category
                 FROM transactions
                 WHERE source = ?1 AND account_id = ?2 AND source_txn_id = ?3",
                params![source, account_id, t.source_txn_id],
                |r| {
                    Ok(StoredTransaction {
                        id: r.get(0)?,
                        date: r.get(1)?,
                        amount: r.get(2)?,
                        description: r.get(3)?,
                        pending: r.get(4)?,
                        user_edited: r.get(5)?,
                        raw: r.get(6)?,
                        category: r.get(7)?,
                    })
                },
            )
            .optional()?;
        match existing {
            None => {
                let added = tx.execute(
                    "INSERT INTO transactions (account_id, date, amount_cents, description, merchant,
                            pending, source, source_txn_id, source_category, raw_json, imported_at, import_id)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                    params![
                        account_id,
                        t.date,
                        t.amount.0,
                        description,
                        t.merchant,
                        t.pending,
                        source,
                        t.source_txn_id,
                        t.category_hint,
                        raw,
                        now,
                        import_id
                    ],
                )?;
                if added == 0 {
                    summary.skipped += 1;
                } else {
                    summary.added += 1;
                }
            }
            // A replay of the authorization (including through a merged alias)
            // cannot roll back the posting date, final amount or posted state.
            Some(old)
                if !old.pending
                    && t.pending
                    && tx.query_row(
                        "SELECT EXISTS (SELECT 1 FROM account_sources
                 WHERE account_id = ?1 AND source = ?2 AND source_account_id != ?3)",
                        params![account_id, source, t.source_account_id],
                        |r| r.get::<_, bool>(0),
                    )? =>
            {
                summary.skipped += 1
            }
            Some(old) => {
                let id = old.id;
                let changed = old.pending != t.pending
                    || (!old.user_edited
                        && (old.date != t.date
                            || old.amount != t.amount.0
                            || old.description != description));
                let mut metadata_changed = false;
                if source == finance::SOURCE {
                    if raw != old.raw || t.category_hint != old.category {
                        let previous = old
                            .raw
                            .as_deref()
                            .and_then(|s| serde_json::from_str(s).ok());
                        let mut merged = if t.raw.is_null() {
                            previous.clone().unwrap_or_default()
                        } else {
                            t.raw.clone()
                        };
                        finance::preserve_transfer(
                            &mut merged,
                            t.category_hint.as_deref(),
                            previous.as_ref(),
                            old.category.as_deref(),
                        );
                        raw = (!merged.is_null()).then(|| merged.to_string());
                    }
                    metadata_changed = (raw.is_some() && raw != old.raw)
                        || (t.category_hint.is_some() && t.category_hint != old.category);
                }
                if changed || metadata_changed {
                    let update_fields = changed && !old.user_edited;
                    tx.execute(
                        "UPDATE transactions SET
                            date = CASE WHEN ?9 THEN ?1 ELSE date END,
                            amount_cents = CASE WHEN ?9 THEN ?2 ELSE amount_cents END,
                            description = CASE WHEN ?9 THEN ?3 ELSE description END,
                            pending = ?4, raw_json = COALESCE(?5, raw_json),
                            source_category = COALESCE(?6, source_category),
                            merchant = CASE WHEN ?9 THEN COALESCE(merchant, ?7) ELSE merchant END
                         WHERE id = ?8",
                        params![
                            t.date,
                            t.amount.0,
                            description,
                            t.pending,
                            raw,
                            t.category_hint,
                            t.merchant,
                            id,
                            update_fields
                        ],
                    )?;
                    if update_fields {
                        let split_total: Option<i64> = tx.query_row(
                            "SELECT sum(amount_cents) FROM splits WHERE transaction_id = ?1",
                            [id],
                            |r| r.get(0),
                        )?;
                        if split_total.is_some_and(|s| s != t.amount.0) {
                            summary.warnings.push(format!(
                                "The amount of {description:?} on {} changed to {}; its split no longer adds up, so review it.",
                                t.date, t.amount
                            ));
                        }
                    }
                    summary.updated += 1;
                } else {
                    summary.skipped += 1;
                }
            }
        }
    }
    if duplicates > 0 {
        summary.warnings.push(format!(
            "{duplicates} rows repeated a transaction id already in this import and were skipped."
        ));
    }

    let mut disputed_dates = HashSet::new();
    let snapshots = mapped_portfolios(
        batch,
        &account_ids,
        &missing_holdings_accounts,
        &mut disputed_dates,
        &mut summary.warnings,
    );
    let estimated = snapshots
        .iter()
        .filter_map(|(&(id, date), p)| match p.valuation {
            Valuation::Estimate(total) => Some((
                id,
                date,
                total.0,
                None,
                if source == ofx::SOURCE {
                    OFX_ESTIMATE
                } else {
                    source
                },
            )),
            _ => None,
        });
    let explicit = batch.balances.iter().filter_map(|b| {
        let &id = account_ids.get(b.source_account_id.as_str())?;
        if disputed_dates.contains(&(id, b.as_of.as_str())) {
            return None;
        }
        let untyped =
            source == finance::SOURCE && batch.untyped_accounts.contains(&b.source_account_id);
        Some((
            id,
            b.as_of.as_str(),
            b.balance.0,
            untyped.then_some(b.source_account_id.as_str()),
            if source == ofx::SOURCE {
                OFX_LEDGER
            } else {
                source
            },
        ))
    });
    let mut reported = HashMap::new();
    for (id, as_of, mut cents, untyped_account, balance_source) in estimated.chain(explicit) {
        if let Some(source_id) = untyped_account {
            let kind: String = tx.query_row(
                "SELECT coalesce((SELECT value FROM meta WHERE key = ?2 AND value NOT GLOB 'untyped:*'), kind)
                 FROM accounts WHERE id = ?1",
                params![id, format!("{FINANCE_KIND}{source_id}")],
                |row| row.get(0),
            )?;
            match AccountKind::parse(&kind) {
                Some(kind) if kind.is_liability() => {
                    cents = cents.checked_neg().ok_or_else(|| {
                        Error::Invalid("A Finance balance is outside the supported range.".into())
                    })?;
                }
                None | Some(AccountKind::Other) if cents != 0 => {
                    summary.warnings.push(
                        "A Finance balance was deferred until the account type is known.".into(),
                    );
                    continue;
                }
                _ => {}
            }
        }
        let written = tx.execute(
            "INSERT INTO balances (account_id, as_of, balance_cents, source) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (account_id, as_of) DO UPDATE SET
                balance_cents = excluded.balance_cents, source = excluded.source, from_holdings = 0
             WHERE excluded.source != ?5 OR balances.from_holdings = 1
                OR balances.source IN (?5, 'ofx', 'opening')",
            params![id, as_of, cents, balance_source, OFX_ESTIMATE],
        )?;
        summary.balances += written as i64;
        let latest = reported.entry(id).or_insert(as_of);
        *latest = (*latest).max(as_of);
    }

    for ((account_id, as_of), portfolio) in snapshots {
        let rows = portfolio.rows;
        let empty_noninvestment = rows.is_empty()
            && !tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM accounts_with_investments WHERE id = ?1)",
                [account_id],
                |r| r.get::<_, bool>(0),
            )?;
        tx.execute(
            "DELETE FROM holdings WHERE account_id = ?1 AND as_of = ?2",
            params![account_id, as_of],
        )?;
        if rows.is_empty() {
            tx.execute(
                "INSERT INTO holdings (account_id, as_of, empty_snapshot, symbol, quantity, value_cents, source)
                 VALUES (?1, ?2, 1, '', '0', 0, ?3)", params![account_id, as_of, source],
            )?;
            // Remember [] even before an older backfill identifies the first position.
            // For a deposit account, an empty securities list says nothing about its balance.
            if empty_noninvestment {
                continue;
            }
        }
        for h in rows {
            tx.execute(
                "INSERT INTO holdings (account_id, as_of, symbol, name, quantity, price,
                        value_cents, cost_basis_cents, source)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    account_id,
                    as_of,
                    h.symbol.trim(),
                    h.name,
                    h.quantity,
                    h.price,
                    h.value.0,
                    h.cost_basis.map(|c| c.0),
                    source
                ],
            )?;
            summary.holdings += 1;
        }
        if matches!(portfolio.valuation, Valuation::Estimate(_)) {
            continue;
        }
        let deferred_ofx = source == ofx::SOURCE && portfolio.valuation == Valuation::Deferred;
        tx.execute(
            "DELETE FROM balances WHERE account_id = ?1 AND as_of = ?2
             AND (source = ?3 OR (?4 AND from_holdings = 1))",
            params![account_id, as_of, OFX_ESTIMATE, deferred_ofx],
        )?;
        if deferred_ofx
            && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM balances WHERE account_id = ?1 AND as_of = ?2
                           AND source = 'ofx' AND from_holdings = 0)",
                params![account_id, as_of],
                |r| r.get::<_, bool>(0),
            )?
        {
            summary.warnings.push(format!("The older OFX balance on {as_of} has an unknown origin. Re-import a ledger balance or confirm the amount in Accounts."));
        }
        if portfolio.valuation == Valuation::Deferred {
            continue;
        }
        // A reported balance can include cash missing from the positions, even when dated earlier.
        if reported
            .get(&account_id)
            .is_some_and(|&latest| latest < as_of)
        {
            tx.execute(
                "DELETE FROM balances WHERE account_id = ?1 AND as_of = ?2 AND from_holdings = 1",
                params![account_id, as_of],
            )?;
            continue;
        }
        tx.execute(
            "INSERT INTO balances (account_id, as_of, balance_cents, source, from_holdings)
             SELECT account_id, as_of, sum(value_cents), ?3, 1 FROM holdings
             WHERE account_id = ?1 AND as_of = ?2
             ON CONFLICT (account_id, as_of) DO UPDATE SET
                balance_cents = excluded.balance_cents, source = excluded.source
             WHERE balances.from_holdings = 1",
            params![account_id, as_of, source],
        )?;
    }

    // Transfers between the owner's accounts, then rules over the new rows.
    let transfers = review::transfer_matches(tx)?;
    review::apply_transfers(tx, &transfers)?;
    summary.transfers_matched = transfers.len() as i64;
    let matches = categories::rule_matches(tx, Some(import_id))?;
    categories::apply_matches(tx, &matches)?;
    // Payments the owner expects, even when the bank words them differently.
    summary.income_streams_matched = crate::income_streams::match_streams(tx)? as i64;
    // Interest and dividends say so; that pass also catches older rows.
    let listed = review::auto_matches(tx, Some(import_id))?;
    review::apply_list_matches(tx, &listed)?;
    summary.categorized_by_merchant_list = listed.len() as i64;
    summary.categorized_by_suggester = crate::suggestions::apply_suggestions(tx)?.0 as i64;
    categories::set_budget_dates(tx)?;
    summary.categorized_by_rules =
        matches.iter().filter(|m| m.category_id.is_some()).count() as i64;

    for id in ranges.keys() {
        summary.coverage.push(coverage_for(tx, *id)?);
    }
    for c in &summary.coverage {
        if !c.gaps.is_empty() {
            summary.warnings.push(format!(
                "{} has {} gap(s) of more than {GAP_DAYS} days with no transactions; the first is {} to {}.",
                c.account,
                c.gaps.len(),
                c.gaps[0].0,
                c.gaps[0].1
            ));
        }
    }
    tx.execute(
        "UPDATE imports SET added = ?1, updated = ?2, skipped = ?3, warnings = ?4 WHERE id = ?5",
        params![
            summary.added,
            summary.updated,
            summary.skipped,
            serde_json::to_string(&summary.warnings).unwrap_or_else(|_| "[]".into()),
            import_id
        ],
    )?;
    Ok(summary)
}

pub(crate) fn day_number(date: &str) -> i64 {
    // Days since 1970-01-01 (inverse of civil_from_days).
    let y: i64 = date[0..4].parse().unwrap_or(1970);
    let m: i64 = date[5..7].parse().unwrap_or(1);
    let d: i64 = date[8..10].parse().unwrap_or(1);
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn coverage_for(conn: &rusqlite::Connection, account_id: i64) -> Result<AccountCoverage> {
    let account: String = conn.query_row(
        "SELECT name FROM accounts WHERE id = ?1",
        [account_id],
        |r| r.get(0),
    )?;
    let dates: Vec<String> = conn
        .prepare("SELECT DISTINCT date FROM transactions WHERE account_id = ?1 ORDER BY date")?
        .query_map([account_id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let transactions: i64 = conn.query_row(
        "SELECT count(*) FROM transactions WHERE account_id = ?1",
        [account_id],
        |r| r.get(0),
    )?;
    let gaps = dates
        .windows(2)
        .filter(|w| day_number(&w[1]) - day_number(&w[0]) > GAP_DAYS)
        .map(|w| (w[0].clone(), w[1].clone()))
        .collect();
    Ok(AccountCoverage {
        account_id,
        account,
        first_date: dates.first().cloned(),
        last_date: dates.last().cloned(),
        transactions,
        gaps,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aureum_core::{
        Cents,
        ingest::{AccountKind, Transaction},
    };

    #[test]
    fn a_legacy_ofx_balance_of_unknown_origin_never_recreates_deferred_cash() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::create(dir.path(), "synthetic import test").unwrap();
        let batch = ofx::parse_ofx(
            "<OFX><INVSTMTRS><DTASOF>20260310
            <INVACCTFROM><BROKERID>broker<ACCTID>A</INVACCTFROM>
            <INVPOSLIST><INVPOS><SECID><UNIQUEID>FDRXX</SECID><UNITS>25000
            <UNITPRICE>1<MKTVAL>25000</INVPOS></INVPOSLIST>
            <INVBAL><AVAILCASH>26000</INVBAL></INVSTMTRS></OFX>",
            None,
        )
        .unwrap();
        vault.import(&batch).unwrap();
        let id = vault.accounts().unwrap()[0].id;
        // Wave 23 stored both ledger balances and cash estimates exactly this way.
        vault
            .conn
            .execute(
                "INSERT INTO balances (account_id, as_of, balance_cents, source, from_holdings)
                            VALUES (?1, '2026-03-10', 5100000, 'ofx', 0)",
                [id],
            )
            .unwrap();
        let imported = vault.import(&batch).unwrap();
        assert!(imported.warnings.iter().any(|w| w.contains("confirm")));
        assert_eq!(vault.account(id).unwrap().balance, Some(Cents(5_100_000)));
        let view = vault.investments().unwrap();
        assert_eq!(view.total_value, Cents(2_500_000));
        assert!(
            view.valuation_warnings
                .iter()
                .any(|w| w.contains("confirm"))
        );
        vault
            .set_balance(id, "2026-03-10", Cents(2_600_000))
            .unwrap();
        let confirmed = vault.investments().unwrap();
        assert_eq!(confirmed.total_value, Cents(2_600_000));
        assert!(confirmed.valuation_warnings.is_empty());
    }

    #[test]
    fn ignored_and_unchanged_transactions_are_counted_as_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::create(dir.path(), "synthetic import test").unwrap();
        let batch = Batch {
            source: "test".into(),
            accounts: vec![SourceAccount {
                source_account_id: "account".into(),
                name: "Checking".into(),
                kind: AccountKind::Checking,
                institution: None,
                mask: None,
            }],
            transactions: ["keep", "duplicate"]
                .map(|source_txn_id| Transaction {
                    source_account_id: "account".into(),
                    source_txn_id: source_txn_id.into(),
                    date: "2025-01-01".into(),
                    amount: Cents(-100),
                    description: "Example".into(),
                    merchant: None,
                    pending: false,
                    category_hint: None,
                    raw: serde_json::Value::Null,
                })
                .into(),
            ..Default::default()
        };
        vault
            .import(&Batch {
                accounts: batch.accounts.clone(),
                source: batch.source.clone(),
                ..Default::default()
            })
            .unwrap();
        vault
            .conn
            .execute(
                "INSERT INTO merge_excluded_transactions VALUES (?1, 'test', 'duplicate')",
                [vault.accounts().unwrap()[0].id],
            )
            .unwrap();

        let preview = vault.preview_import(&batch).unwrap();
        assert_eq!((preview.added, preview.skipped), (1, 1));
        let imported = vault.import(&batch).unwrap();
        assert_eq!(
            (
                imported.added,
                imported.skipped,
                imported.coverage[0].transactions
            ),
            (1, 1, 1)
        );
        let repeated = vault.import(&batch).unwrap();
        assert_eq!(
            (repeated.added, repeated.updated, repeated.skipped),
            (0, 0, 2)
        );
        assert_eq!(vault.imports().unwrap()[0].skipped, 2);
    }

    #[test]
    fn day_numbers_match_the_civil_calendar() {
        for n in [0, 1, 59, 365, 20_512, 30_000] {
            let (y, m, d) = crate::civil_from_days(n);
            assert_eq!(super::day_number(&format!("{y:04}-{m:02}-{d:02}")), n);
        }
    }
}
