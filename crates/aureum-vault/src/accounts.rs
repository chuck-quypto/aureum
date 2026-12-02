use crate::{Error, Result, Vault, check_date, cost_basis::SavedBasisMerge, invalid};
use aureum_core::{Cents, ingest::AccountKind};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

/// Meta key: SimpleFIN copies the unlock repair could not merge.
pub(crate) const DUPLICATES_KEY: &str = "simplefin_duplicates_left";

pub const TAX_TREATMENTS: [&str; 4] = ["taxable", "traditional", "roth", "hsa"];

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Account {
    pub id: i64,
    pub name: String,
    pub kind: String,
    pub institution: Option<String>,
    pub mask: Option<String>,
    pub tax_treatment: String,
    pub archived: bool,
    /// `source:source_account_id` for each feed mapped to this account.
    pub sources: Vec<String>,
    pub balance: Option<Cents>,
    pub balance_as_of: Option<String>,
    pub transaction_count: i64,
    pub first_date: Option<String>,
    pub last_date: Option<String>,
    /// Dates that still have both an empty observation and positions after a legacy merge.
    pub holdings_conflicts: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct BalanceHistory {
    pub added: i64,
    /// Days that already had a balance, which is kept.
    pub kept: i64,
    /// Names in the file that match no account.
    pub unknown_accounts: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct HistoryTrim {
    pub transactions: i64,
    pub balances: i64,
    /// Closed accounts removed because nothing is left in them.
    pub accounts: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NewAccount {
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub institution: Option<String>,
    #[serde(default)]
    pub tax_treatment: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct AccountUpdate {
    pub name: Option<String>,
    pub kind: Option<String>,
    pub institution: Option<String>,
    pub tax_treatment: Option<String>,
    pub archived: Option<bool>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct BalancePoint {
    pub as_of: String,
    pub balance: Cents,
    pub source: String,
}

/// A transaction in the overlapping date range of two different feeds.
#[derive(Debug, Clone, Serialize)]
pub struct MergeTransaction {
    pub id: i64,
    pub account_id: i64,
    pub source: String,
    pub date: String,
    pub amount: Cents,
    pub description: String,
    pub merchant: Option<String>,
    pub note: Option<String>,
    pub annotated: bool,
    pub split: bool,
    pub owner_category: bool,
    pub pending: bool,
    pub same_source_match: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflicting_source_id: Option<String>,
    #[serde(skip)]
    overlaps: bool,
    #[serde(skip)]
    identity: String,
}

#[derive(Debug, Serialize)]
pub struct MergeReview {
    pub generation: String,
    pub rows: Vec<MergeTransaction>,
    pub conflicts: Vec<String>,
}

pub(crate) struct MergeSnapshot {
    accounts: (i64, i64),
    generation: String,
    changes: u64,
    identities: Vec<String>,
}

static MERGE_GENERATION: AtomicU64 = AtomicU64::new(0);

/// A reviewed transaction ID and, for a duplicate, the ID to keep instead.
pub type MergeChoice = (i64, Option<i64>);

fn check_kind(kind: &str) -> Result<()> {
    match AccountKind::parse(kind) {
        Some(_) => Ok(()),
        None => invalid(format!("{kind:?} is not an account kind.")),
    }
}

fn check_tax(t: &str) -> Result<()> {
    if TAX_TREATMENTS.contains(&t) {
        Ok(())
    } else {
        invalid(format!(
            "{t:?} is not a tax treatment; use taxable, traditional, roth or hsa."
        ))
    }
}

fn check_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 120 {
        return invalid("Give the account a name of 1 to 120 characters.");
    }
    Ok(name.to_owned())
}

/// The default tax treatment for a new account of `kind`.
/// The tax treatment an imported account starts with; the name catches
/// Roth and HSA accounts.
pub(crate) fn guess_tax(kind: AccountKind, name: &str) -> &'static str {
    let name = name.to_ascii_lowercase();
    if name.contains("roth") {
        "roth"
    } else if name.contains("hsa") || name.contains("health savings") {
        "hsa"
    } else {
        default_tax(kind)
    }
}

pub(crate) fn default_tax(kind: AccountKind) -> &'static str {
    match kind {
        AccountKind::Retirement | AccountKind::IncomeStream => "traditional",
        _ => "taxable",
    }
}

impl Vault {
    pub fn accounts(&self) -> Result<Vec<Account>> {
        let mut stmt = self.conn.prepare(
            "SELECT a.id, a.name, a.kind, a.institution, a.mask, a.tax_treatment, a.archived,
                    (SELECT group_concat(source || ':' || source_account_id, char(31))
                       FROM account_sources s WHERE s.account_id = a.id),
                    b.balance_cents, b.as_of,
                    (SELECT count(*) FROM transactions t WHERE t.account_id = a.id),
                    (SELECT min(date) FROM transactions t WHERE t.account_id = a.id),
                    (SELECT max(date) FROM transactions t WHERE t.account_id = a.id),
                    (SELECT group_concat(as_of, ',') FROM (
                        SELECT as_of FROM holdings WHERE account_id = a.id GROUP BY as_of
                        HAVING min(empty_snapshot) != max(empty_snapshot) ORDER BY as_of))
             FROM accounts a
             LEFT JOIN balances b ON b.account_id = a.id
                  AND b.as_of = (SELECT max(as_of) FROM balances WHERE account_id = a.id)
             ORDER BY a.archived, a.kind, a.name",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Account {
                id: r.get(0)?,
                name: r.get(1)?,
                kind: r.get(2)?,
                institution: r.get(3)?,
                mask: r.get(4)?,
                tax_treatment: r.get(5)?,
                archived: r.get(6)?,
                sources: r
                    .get::<_, Option<String>>(7)?
                    .map(|s| s.split('\u{1f}').map(str::to_owned).collect())
                    .unwrap_or_default(),
                balance: r.get::<_, Option<i64>>(8)?.map(Cents),
                balance_as_of: r.get(9)?,
                transaction_count: r.get(10)?,
                first_date: r.get(11)?,
                last_date: r.get(12)?,
                holdings_conflicts: r
                    .get::<_, Option<String>>(13)?
                    .map(|s| s.split(',').map(str::to_owned).collect())
                    .unwrap_or_default(),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn account(&self, id: i64) -> Result<Account> {
        self.accounts()?
            .into_iter()
            .find(|a| a.id == id)
            .ok_or(Error::Missing("That account"))
    }

    /// Adds an account with no feed, for things like a 401(k), HSA, pension or property.
    pub fn add_account(&mut self, new: NewAccount) -> Result<i64> {
        let name = check_name(&new.name)?;
        check_kind(&new.kind)?;
        let tax = new.tax_treatment.unwrap_or_else(|| {
            default_tax(AccountKind::parse(&new.kind).unwrap_or(AccountKind::Other)).into()
        });
        check_tax(&tax)?;
        self.conn.execute(
            "INSERT INTO accounts (name, kind, institution, tax_treatment) VALUES (?1, ?2, ?3, ?4)",
            params![name, new.kind, new.institution, tax],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn update_account(&mut self, id: i64, update: AccountUpdate) -> Result<()> {
        let tx = self.tx()?;
        let (old_name, old_kind): (String, String) = tx
            .query_row("SELECT name, kind FROM accounts WHERE id = ?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?
            .ok_or(Error::Missing("That account"))?;
        if let Some(name) = update.name {
            let name = check_name(&name)?;
            if name != old_name
                && crate::import::legacy_csv_id(&name) == crate::import::legacy_csv_id(&old_name)
            {
                crate::import::remember_csv_name(&tx, id, &old_name, false)?;
            }
            tx.execute(
                "UPDATE accounts SET name = ?1 WHERE id = ?2",
                params![name, id],
            )?;
        }
        if let Some(kind) = update.kind {
            check_kind(&kind)?;
            tx.execute(
                "UPDATE accounts SET kind = ?1 WHERE id = ?2",
                params![kind, id],
            )?;
            crate::import::clear_finance_placeholder(&tx, id)?;
            let investment =
                |kind| AccountKind::parse(kind).is_some_and(AccountKind::is_investment);
            if investment(&kind) && !investment(&old_kind) {
                crate::returns::inherit_trim_on_reclassification(&tx, id)?;
            }
        }
        if let Some(institution) = update.institution {
            let institution = Some(institution.trim().to_owned()).filter(|s| !s.is_empty());
            tx.execute(
                "UPDATE accounts SET institution = ?1 WHERE id = ?2",
                params![institution, id],
            )?;
        }
        if let Some(tax) = update.tax_treatment {
            check_tax(&tax)?;
            tx.execute(
                "UPDATE accounts SET tax_treatment = ?1 WHERE id = ?2",
                params![tax, id],
            )?;
        }
        if let Some(archived) = update.archived {
            tx.execute(
                "UPDATE accounts SET archived = ?1 WHERE id = ?2",
                params![archived, id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Deletes an account with all its transactions, balances and holdings.
    pub fn delete_account(&mut self, id: i64) -> Result<()> {
        let tx = self.tx()?;
        delete_account(&tx, id, None)?;
        tx.commit()?;
        Ok(())
    }

    /// Trim older transactions and balances, keeping a valuation for surviving accounts.
    pub fn trim_history(&mut self, before: &str, apply: bool) -> Result<HistoryTrim> {
        check_date(before)?;
        let mut openings = Vec::new();
        let opening_date: String =
            self.conn
                .query_row("SELECT date(?1, '-1 day')", [before], |r| r.get(0))?;
        if apply {
            for account in self.accounts()? {
                let kind = AccountKind::parse(&account.kind).unwrap_or(AccountKind::Other);
                if crate::reports::rolls_balance(kind)
                    && account.first_date.as_deref().is_some_and(|d| d < before)
                    && let Some(balance) = self.balance_on(account.id, kind, &opening_date)?
                {
                    openings.push((account.id, balance));
                }
            }
        }
        let tx = self.tx()?;
        let transactions: i64 = tx.query_row(
            "SELECT count(*) FROM transactions WHERE date < ?1",
            [before],
            |r| r.get(0),
        )?;
        let emptied_accounts = "FROM accounts a WHERE archived = 1
                   AND NOT EXISTS (SELECT 1 FROM transactions WHERE account_id = a.id AND date >= ?1)
                   AND NOT EXISTS (SELECT 1 FROM balances WHERE account_id = a.id AND as_of >= ?1)
                   AND NOT EXISTS (SELECT 1 FROM holdings WHERE account_id = a.id AND as_of >= ?1)";
        let emptied: Vec<(i64, String)> = tx
            .prepare(&format!("SELECT id, name {emptied_accounts} ORDER BY name"))?
            .query_map([before], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        // A synthetic opening doesn't replace the last reported valuation.
        let removed_balances = format!(
            "FROM balances AS b WHERE b.as_of < ?1
               AND (b.account_id IN (SELECT id {emptied_accounts})
                    OR EXISTS (SELECT 1 FROM balances AS newer WHERE newer.account_id = b.account_id
                               AND newer.as_of > b.as_of AND newer.as_of < ?1
                               AND (newer.source != 'opening' OR b.source = 'opening')))"
        );
        let balances = tx.query_row(
            &format!("SELECT count(*) {removed_balances}"),
            [before],
            |r| r.get(0),
        )?;
        if apply {
            crate::returns::record_trim_cutoff(&tx, before)?;
            tx.execute(
                "INSERT INTO meta (key, value)
                 SELECT ?2 || account_id, max(date) FROM (
                     SELECT account_id, date FROM posted_transfers
                     UNION ALL
                     SELECT t.account_id, t.date FROM transactions t
                     JOIN accounts_with_investments a ON a.id = t.account_id
                     JOIN bank_ledger l ON l.transaction_id = t.id
                     WHERE t.pending = 0 AND l.category_id IS NULL AND l.amount_cents != 0
                 )
                 WHERE date < ?1 GROUP BY account_id
                 ON CONFLICT (key) DO UPDATE SET value = max(meta.value, excluded.value)",
                params![before, crate::returns::TRIMMED_FLOWS],
            )?;
            tx.execute("DELETE FROM transactions WHERE date < ?1", [before])?;
            tx.execute(&format!("DELETE {removed_balances}"), [before])?;
            for (id, _) in &emptied {
                delete_account(&tx, *id, None)?;
            }
            // End-of-day balances immediately before the cutoff include only the removed transactions.
            for (id, balance) in openings {
                tx.execute(
                    "INSERT INTO balances (account_id, as_of, balance_cents, source)
                     SELECT id, ?2, ?3, 'opening' FROM accounts WHERE id = ?1
                     ON CONFLICT (account_id, as_of) DO NOTHING",
                    params![id, opening_date, balance.0],
                )?;
            }
            tx.commit()?;
        }
        Ok(HistoryTrim {
            transactions,
            balances,
            accounts: emptied.into_iter().map(|(_, name)| name).collect(),
        })
    }

    /// Adds past balances from a `Date,Account,Balance` file, matching
    /// accounts by name. A balance already recorded for that day is kept.
    /// These are left out of returns, which need the money moved in and out
    /// alongside each value.
    pub fn import_balance_history(&mut self, text: &str) -> Result<BalanceHistory> {
        let rows = aureum_core::ingest::balances::parse(text)
            .map_err(|e| Error::Invalid(e.to_string()))?;
        let tx = self.tx()?;
        let mut out = BalanceHistory {
            added: 0,
            kept: 0,
            unknown_accounts: Vec::new(),
        };
        for r in &rows {
            let (id, matches): (Option<i64>, i64) = tx.query_row(
                "SELECT min(id), count(*) FROM accounts WHERE name = ?1",
                [&r.account],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            if matches > 1 {
                return invalid(format!(
                    "More than one account is named {:?}. Give the accounts distinct names and update the CSV before importing past balances.",
                    r.account
                ));
            }
            let Some(id) = id else {
                if !out.unknown_accounts.contains(&r.account) {
                    out.unknown_accounts.push(r.account.clone());
                }
                continue;
            };
            let n = tx.execute(
                "INSERT INTO balances (account_id, as_of, balance_cents, source)
                 VALUES (?1, ?2, ?3, 'history') ON CONFLICT (account_id, as_of) DO NOTHING",
                params![id, r.date, r.balance.0],
            )?;
            if n == 1 {
                out.added += 1;
            } else {
                out.kept += 1;
            }
        }
        tx.commit()?;
        Ok(out)
    }

    /// Moves everything from account `from` into `into` and deletes `from`.
    /// Use it when two sources feed the same real account. Transactions that
    /// both accounts already hold under the same source id stay in `into`.
    /// Merge without overlapping feeds. Saved basis ties keep the destination's record.
    /// Folds accounts that a connection-scoped SimpleFIN sync created next to
    /// the account an older sync made for the same bank account, keeping the
    /// older one with the owner's name and settings. Returns the names kept.
    /// A pair whose copies disagree is left for the owner to merge by hand.
    pub fn merge_simplefin_duplicates(&mut self) -> Result<Vec<String>> {
        let source = aureum_core::ingest::simplefin::SOURCE;
        let links: Vec<(String, i64)> = self
            .conn
            .prepare("SELECT source_account_id, account_id FROM account_sources WHERE source = ?1")?
            .query_map([source], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let bare: BTreeMap<&str, i64> = links
            .iter()
            .filter(|(key, _)| !key.starts_with(' '))
            .map(|(key, id)| (key.as_str(), *id))
            .collect();
        let mut scoped: BTreeMap<String, Vec<i64>> = BTreeMap::new();
        for (key, id) in &links {
            if let Some(legacy) = aureum_core::ingest::simplefin::legacy_account_id(key) {
                scoped.entry(legacy).or_default().push(*id);
            }
        }
        let mut kept = Vec::new();
        let mut stuck = Vec::new();
        for (legacy, copies) in scoped {
            let (Some(&into), [from]) = (bare.get(legacy.as_str()), copies.as_slice()) else {
                continue;
            };
            if *from == into {
                continue;
            }
            let name = self.account(into)?.name;
            match self.fold_copy(*from, into) {
                Ok(()) => kept.push(name),
                Err(e) => stuck.push(format!("{name}: {e}")),
            }
        }
        // What changed lists copies that still need merging by hand.
        if stuck.is_empty() {
            self.meta_delete(DUPLICATES_KEY)?;
        } else {
            self.meta_set(
                DUPLICATES_KEY,
                &serde_json::to_string(&stuck).unwrap_or_default(),
            )?;
        }
        Ok(kept)
    }

    /// The copy only ever held SimpleFIN rows that the original's feed would
    /// have brought in too. Rows the owner had already set aside as duplicates
    /// of another source in the original stay out, and every other row is kept,
    /// even where the original also has Empower, CSV or OFX history that week.
    fn fold_copy(&mut self, from: i64, into: i64) -> Result<()> {
        // The copy holds the newer bank data for a transaction both have (a
        // pending charge that has since posted), as a re-import would bring
        // in; the original keeps the owner's annotations.
        self.conn.execute(
            "UPDATE transactions AS k SET date = d.date, amount_cents = d.amount_cents,
                 description = d.description, pending = d.pending
             FROM transactions d
             WHERE k.account_id = ?2 AND d.account_id = ?1 AND NOT k.user_edited
               AND d.source = k.source AND d.source_txn_id = k.source_txn_id",
            params![from, into],
        )?;
        self.conn.execute(
            "UPDATE transactions AS d SET note = k.note, merchant = k.merchant,
                 big_ticket = k.big_ticket, decum_project_id = k.decum_project_id,
                 category_id = k.category_id, category_by = k.category_by, rule_id = k.rule_id
             FROM transactions k
             WHERE k.account_id = ?2 AND d.account_id = ?1
               AND d.source = k.source AND d.source_txn_id = k.source_txn_id
               AND (k.category_by IS NOT NULL OR k.note IS NOT NULL OR k.merchant IS NOT NULL)",
            params![from, into],
        )?;
        let review = self.account_merge_review(from, into)?;
        if !review.conflicts.is_empty() {
            return invalid(review.conflicts.join(" "));
        }
        let excluded = self.conn.execute(
            "DELETE FROM transactions WHERE account_id = ?1 AND EXISTS (
                 SELECT 1 FROM merge_excluded_transactions x
                 WHERE x.account_id = ?2 AND x.source = transactions.source
                   AND x.source_txn_id = transactions.source_txn_id)",
            params![from, into],
        )?;
        let review = if excluded > 0 {
            self.account_merge_review(from, into)?
        } else {
            review
        };
        let keep_all: Vec<MergeChoice> = review.rows.iter().map(|row| (row.id, None)).collect();
        self.merge_accounts_reviewed(from, into, &keep_all)
    }

    pub fn merge_accounts(&mut self, from: i64, into: i64) -> Result<()> {
        self.merge_with_review(from, into, None)
    }

    pub fn merge_account_overlaps(&self, from: i64, into: i64) -> Result<Vec<MergeTransaction>> {
        Ok(self.account_merge_review(from, into)?.rows)
    }

    pub fn account_merge_review(&self, from: i64, into: i64) -> Result<MergeReview> {
        let rows = merge_overlaps(&self.conn, from, into)?;
        let duplicates = same_source_duplicates(&rows, into);
        let mut reviewed = review_rows(&rows, &duplicates);
        let mut conflicts = Vec::new();
        for (kept, discarded) in &duplicates {
            if let Some(message) = same_source_conflict(&self.conn, kept, discarded)? {
                conflicts.push(message);
                for row in [*kept, *discarded] {
                    if !reviewed.iter().any(|existing| existing.id == row.id) {
                        reviewed.push(row.clone());
                    }
                }
            }
        }
        let holdings = HoldingMerge::inspect(&self.conn, from, into)?;
        conflicts.extend(
            holdings
                .overlaps
                .iter()
                .filter_map(HoldingOverlap::basis_conflict),
        );
        if let Some(conflict) = crate::cost_basis::merge_saved_basis(
            &self.conn,
            from,
            into,
            &holdings.quantities(&self.conn, from, into)?,
            SavedBasisMerge::Preview,
        )? {
            conflicts.push(conflict);
        }
        let generation = MERGE_GENERATION.fetch_add(1, Ordering::Relaxed).to_string();
        self.merge_review.replace(Some(MergeSnapshot {
            accounts: (from, into),
            generation: generation.clone(),
            changes: self.changes(),
            identities: rows.iter().map(|row| row.identity.clone()).collect(),
        }));
        Ok(MergeReview {
            generation,
            rows: reviewed,
            conflicts,
        })
    }

    /// Decide every row returned by `merge_account_overlaps`. None keeps the row.
    /// Some(id) identifies the other feed's copy to keep, including on re-import.
    pub fn merge_accounts_reviewed(
        &mut self,
        from: i64,
        into: i64,
        choices: &[MergeChoice],
    ) -> Result<()> {
        self.merge_with_review(from, into, Some((None, choices)))
    }

    pub fn merge_accounts_with_review(
        &mut self,
        from: i64,
        into: i64,
        generation: &str,
        choices: &[MergeChoice],
    ) -> Result<()> {
        self.merge_with_review(from, into, Some((Some(generation), choices)))
    }

    fn merge_with_review(
        &mut self,
        from: i64,
        into: i64,
        review: Option<(Option<&str>, &[MergeChoice])>,
    ) -> Result<()> {
        let rows = merge_overlaps(&self.conn, from, into)?;
        if let Some((generation, _)) = review
            && !self
                .merge_review
                .get_mut()
                .as_ref()
                .is_some_and(|snapshot| {
                    snapshot.accounts == (from, into)
                        && snapshot
                            .identities
                            .iter()
                            .eq(rows.iter().map(|row| &row.identity))
                        && generation.is_none_or(|generation| {
                            snapshot.generation == generation
                                && snapshot.changes == self.conn.total_changes()
                        })
                })
        {
            return invalid(
                "The account history has changed. Open Review merge again before merging.",
            );
        }
        let duplicates = same_source_duplicates(&rows, into);
        let mut overlap = review_rows(&rows, &duplicates);
        let tx = self.tx()?;
        if review.is_none()
            && let (Some(first), Some(last)) = (overlap.first(), overlap.last())
        {
            let sources: BTreeSet<_> = overlap.iter().map(|t| t.source.as_str()).collect();
            return invalid(format!(
                "Transaction histories from {} overlap from {} through {}. Review the rows and choose which copies to keep before merging.",
                sources.into_iter().collect::<Vec<_>>().join(", "),
                first.date,
                last.date
            ));
        }
        for (kept, discarded) in &duplicates {
            if let Some(message) = same_source_conflict(&tx, kept, discarded)? {
                return invalid(message);
            }
            combine_annotations(&tx, kept, discarded)?;
            tx.execute("DELETE FROM transactions WHERE id = ?1", [discarded.id])?;
            if let Some(row) = overlap.iter_mut().find(|row| row.id == kept.id) {
                row.split |= discarded.split;
                row.owner_category |= discarded.owner_category;
            }
        }
        if let Some((_, choices)) = review {
            apply_merge_choices(&tx, into, &overlap, choices)?;
        }
        tx.execute(
            "UPDATE transactions SET account_id = ?2 WHERE account_id = ?1",
            params![from, into],
        )?;
        // The direct library merge has always used the destination's saved basis on ties.
        let basis_merge = if review.is_some() {
            SavedBasisMerge::Apply
        } else {
            SavedBasisMerge::KeepDestinationOnConflict
        };
        merge_valuations(&tx, from, into, basis_merge)?;
        tx.execute(
            "INSERT OR IGNORE INTO merge_excluded_transactions
             SELECT ?2, source, source_txn_id FROM merge_excluded_transactions WHERE account_id = ?1",
            params![from, into],
        )?;
        tx.execute(
            "UPDATE account_sources SET account_id = ?2 WHERE account_id = ?1",
            params![from, into],
        )?;
        tx.execute(
            "UPDATE rules SET account_id = ?2 WHERE account_id = ?1",
            params![from, into],
        )?;
        tx.execute(
            "UPDATE income_streams SET account_id = ?2 WHERE account_id = ?1",
            params![from, into],
        )?;
        delete_account(&tx, from, Some(into))?;
        if !rows.is_empty() {
            crate::categories::set_budget_dates(&tx)?;
        }
        // Deposits that moved accounts can now fit an expected payment.
        crate::income_streams::match_streams(&tx)?;
        tx.commit()?;
        *self.merge_review.get_mut() = None;
        Ok(())
    }

    /// Maps a source's account id to an existing account, so an import from
    /// that source lands in it. Replaces any earlier mapping of that id.
    pub fn link_source(
        &mut self,
        source: &str,
        source_account_id: &str,
        account_id: i64,
    ) -> Result<()> {
        self.account(account_id)?;
        link_source(&self.conn, source, source_account_id, account_id)
    }

    /// Records a balance by hand (or replaces the one on that date).
    pub fn set_balance(&mut self, account_id: i64, as_of: &str, balance: Cents) -> Result<()> {
        check_date(as_of)?;
        self.account(account_id)?;
        self.conn.execute(
            "INSERT INTO balances (account_id, as_of, balance_cents, source)
             VALUES (?1, ?2, ?3, 'manual')
             ON CONFLICT (account_id, as_of) DO UPDATE SET
                balance_cents = excluded.balance_cents, source = 'manual', from_holdings = 0",
            params![account_id, as_of, balance.0],
        )?;
        Ok(())
    }

    pub fn delete_balance(&mut self, account_id: i64, as_of: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM balances WHERE account_id = ?1 AND as_of = ?2",
            params![account_id, as_of],
        )?;
        Ok(())
    }

    pub fn balances(&self, account_id: i64) -> Result<Vec<BalancePoint>> {
        let mut stmt = self.conn.prepare(
            "SELECT as_of, balance_cents, source FROM balances
             WHERE account_id = ?1 ORDER BY as_of DESC",
        )?;
        let rows = stmt.query_map([account_id], |r| {
            Ok(BalancePoint {
                as_of: r.get(0)?,
                balance: Cents(r.get(1)?),
                source: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

fn merge_overlaps(conn: &Connection, from: i64, into: i64) -> Result<Vec<MergeTransaction>> {
    if from == into {
        return invalid("Choose two different accounts to merge.");
    }
    if conn.query_row(
        "SELECT count(*) FROM accounts WHERE id IN (?1, ?2)",
        params![from, into],
        |r| r.get::<_, i64>(0),
    )? != 2
    {
        return Err(Error::Missing("That account"));
    }
    let mut stmt = conn.prepare(
        "WITH coverage AS (
             SELECT account_id, source, min(date) AS first, max(date) AS last FROM transactions
             WHERE account_id IN (?1, ?2) AND source != 'manual' GROUP BY account_id, source
         )
         SELECT t.id, t.account_id, t.source, t.date, t.amount_cents, t.description, t.merchant, t.note,
                EXISTS (SELECT 1 FROM splits WHERE transaction_id = t.id) AS split,
                t.user_edited OR t.note IS NOT NULL OR t.big_ticket IS NOT NULL OR t.decum_project_id IS NOT NULL
                  OR t.income_stream_extra OR EXISTS (SELECT 1 FROM category_history WHERE transaction_id = t.id),
                coalesce(t.category_by NOT IN ('rule','transfer','merchants','suggester','income'), 0),
                t.pending, other.id,
                t.source != 'manual' AND EXISTS (SELECT 1 FROM coverage c
                    WHERE c.account_id != t.account_id AND c.source != t.source
                      AND t.date BETWEEN c.first AND c.last) AS overlaps,
                json_array(t.id, t.account_id, t.source, t.source_txn_id, t.date,
                           t.amount_cents, t.description, t.pending),
                CASE WHEN (t.date, t.amount_cents, lower(trim(t.description))) !=
                           (other.date, other.amount_cents, lower(trim(other.description)))
                     THEN t.source_txn_id END
         FROM transactions t LEFT JOIN transactions other
           ON other.account_id = CASE t.account_id WHEN ?1 THEN ?2 ELSE ?1 END
          AND other.source = t.source AND other.source_txn_id = t.source_txn_id
         WHERE t.account_id IN (?1, ?2) AND (other.id IS NOT NULL OR overlaps)
         ORDER BY t.date, t.account_id, t.id",
    )?;
    Ok(stmt
        .query_map(params![from, into], |r| {
            let split = r.get(8)?;
            let owner_category = r.get(10)?;
            Ok(MergeTransaction {
                id: r.get(0)?,
                account_id: r.get(1)?,
                source: r.get(2)?,
                date: r.get(3)?,
                amount: Cents(r.get(4)?),
                description: r.get(5)?,
                merchant: r.get(6)?,
                note: r.get(7)?,
                split,
                owner_category,
                annotated: split || owner_category || r.get::<_, bool>(9)?,
                pending: r.get(11)?,
                same_source_match: r.get(12)?,
                conflicting_source_id: r.get(15)?,
                overlaps: r.get(13)?,
                identity: r.get(14)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

fn same_source_duplicates(
    rows: &[MergeTransaction],
    into: i64,
) -> Vec<(&MergeTransaction, &MergeTransaction)> {
    let by_id: BTreeMap<_, _> = rows.iter().map(|r| (r.id, r)).collect();
    rows.iter()
        .filter_map(|row| {
            let twin = row.same_source_match.filter(|&id| row.id < id)?;
            let other = by_id[&twin];
            Some(if row.pending == other.pending {
                if row.account_id == into {
                    (row, other)
                } else {
                    (other, row)
                }
            } else if row.pending {
                (other, row)
            } else {
                (row, other)
            })
        })
        .collect()
}

fn review_rows(
    rows: &[MergeTransaction],
    duplicates: &[(&MergeTransaction, &MergeTransaction)],
) -> Vec<MergeTransaction> {
    let survivors: BTreeMap<_, _> = duplicates
        .iter()
        .map(|(keep, discard)| (discard.id, keep.id))
        .collect();
    let overlapping: HashSet<_> = rows
        .iter()
        .filter(|row| row.overlaps)
        .map(|row| *survivors.get(&row.id).unwrap_or(&row.id))
        .collect();
    rows.iter()
        .filter(|row| overlapping.contains(&row.id))
        .cloned()
        .collect()
}

fn same_source_conflict(
    conn: &Connection,
    kept: &MergeTransaction,
    discarded: &MergeTransaction,
) -> Result<Option<String>> {
    let details_conflict = kept.conflicting_source_id.is_some();
    let reason = if details_conflict {
        "have different payment details. Verify the source IDs in the original files before merging."
    } else if conflicting_annotations(conn, kept, discarded)? {
        "have conflicting annotations. Reconcile them in Transactions before merging."
    } else {
        return Ok(None);
    };
    Ok(Some(format!(
        "Transactions #{} and #{} share a source ID and {reason}",
        kept.id, discarded.id
    )))
}

fn apply_merge_choices(
    conn: &Connection,
    into: i64,
    rows: &[MergeTransaction],
    choices: &[MergeChoice],
) -> Result<()> {
    let by_id: BTreeMap<_, _> = rows.iter().map(|r| (r.id, r)).collect();
    let decisions: BTreeMap<_, _> = choices.iter().copied().collect();
    if choices.len() != rows.len() || !decisions.keys().eq(by_id.keys()) {
        return invalid(
            "The overlapping transactions have changed. Review every row before merging.",
        );
    }
    let mut paired = HashSet::new();
    for &(discarded_id, keep) in choices {
        let Some(kept_id) = keep else { continue };
        let discarded = by_id[&discarded_id];
        let Some(&kept) = by_id.get(&kept_id) else {
            return invalid("Choose a matching transaction from the other account.");
        };
        if (kept.account_id == discarded.account_id
            && kept.same_source_match.is_none()
            && discarded.same_source_match.is_none())
            || kept.source == discarded.source
            || decisions[&kept_id].is_some()
            || !paired.insert(kept_id)
        {
            return invalid(
                "Pair each duplicate with one retained transaction from the other feed.",
            );
        }
        let (kept, discarded) = if kept.pending && !discarded.pending {
            (discarded, kept)
        } else {
            (kept, discarded)
        };
        if conflicting_annotations(conn, kept, discarded)? {
            return invalid(format!(
                "Reconcile the annotations on transactions #{} and #{}, or keep both.",
                discarded.id, kept.id
            ));
        }
        combine_annotations(conn, kept, discarded)?;
        conn.execute("INSERT INTO merge_excluded_transactions SELECT ?1, source, source_txn_id FROM transactions WHERE id = ?2
                      ON CONFLICT DO NOTHING", params![into, discarded.id])?;
        conn.execute("DELETE FROM transactions WHERE id = ?1", [discarded.id])?;
    }
    Ok(())
}

fn conflicting_annotations(
    conn: &Connection,
    kept: &MergeTransaction,
    discarded: &MergeTransaction,
) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM transactions k, transactions d WHERE k.id = ?1 AND d.id = ?2 AND (
             k.note != d.note OR k.merchant != d.merchant OR k.big_ticket != d.big_ticket
             OR k.decum_project_id != d.decum_project_id
             OR (k.income_stream_extra AND d.income_stream_extra AND k.income_stream_id != d.income_stream_id)
             OR (?3 AND k.category_id IS NOT d.category_id)
             OR (k.user_edited AND d.user_edited AND
                 (k.amount_cents, k.date, k.description) != (d.amount_cents, d.date, d.description))
             OR (NOT k.pending AND d.pending AND d.user_edited AND
                 (k.amount_cents, k.date, k.description) != (d.amount_cents, d.date, d.description))
             OR (k.amount_cents != d.amount_cents AND ((?4 AND d.user_edited) OR (?5 AND NOT d.user_edited)))
             OR (?4 AND ?5 AND
                 (SELECT json_group_array(json_array(category_id, amount_cents, note) ORDER BY position)
                  FROM splits WHERE transaction_id = k.id) !=
                 (SELECT json_group_array(json_array(category_id, amount_cents, note) ORDER BY position)
                  FROM splits WHERE transaction_id = d.id))))",
        params![kept.id, discarded.id, kept.owner_category && discarded.owner_category, kept.split, discarded.split], |r| r.get(0),
    )?)
}

fn combine_annotations(
    conn: &Connection,
    kept: &MergeTransaction,
    discarded: &MergeTransaction,
) -> Result<()> {
    conn.execute(
        "UPDATE transactions AS k SET
             date = CASE WHEN d.user_edited THEN d.date ELSE k.date END,
             description = CASE WHEN d.user_edited THEN d.description ELSE k.description END,
             amount_cents = CASE WHEN d.user_edited THEN d.amount_cents ELSE k.amount_cents END,
             user_edited = k.user_edited OR d.user_edited, note = coalesce(k.note, d.note),
             merchant = coalesce(k.merchant, d.merchant), big_ticket = coalesce(k.big_ticket, d.big_ticket),
             decum_project_id = coalesce(k.decum_project_id, d.decum_project_id),
             income_stream_id = CASE WHEN d.income_stream_extra THEN d.income_stream_id ELSE coalesce(k.income_stream_id, d.income_stream_id) END,
             income_stream_extra = k.income_stream_extra OR d.income_stream_extra
         FROM transactions d WHERE k.id = ?1 AND d.id = ?2",
        params![kept.id, discarded.id],
    )?;
    let copied_category = conn.execute(
        "UPDATE transactions AS k SET category_id = d.category_id, category_by = d.category_by, rule_id = d.rule_id
         FROM transactions d WHERE k.id = ?1 AND d.id = ?2 AND d.category_by IS NOT NULL
           AND (?3 OR k.category_by IS NULL)",
        params![kept.id, discarded.id, discarded.owner_category && !kept.owner_category],
    )?;
    if copied_category > 0 {
        // The categorization trigger records the current user. Keep the original attribution.
        conn.execute(
            "UPDATE transactions AS k SET category_who = d.category_who FROM transactions d
                      WHERE k.id = ?1 AND d.id = ?2",
            params![kept.id, discarded.id],
        )?;
    }
    if discarded.split && !kept.split {
        conn.execute(
            "UPDATE splits SET transaction_id = ?1 WHERE transaction_id = ?2",
            params![kept.id, discarded.id],
        )?;
    }
    conn.execute(
        "UPDATE category_history SET transaction_id = ?1 WHERE transaction_id = ?2",
        params![kept.id, discarded.id],
    )?;
    Ok(())
}

struct HoldingOverlap {
    date: String,
    symbol: String,
    from_row: i64,
    into_row: i64,
    compatible: bool,
    from_basis: Option<i64>,
    into_basis: Option<i64>,
}

impl HoldingOverlap {
    fn basis_conflict(&self) -> Option<String> {
        let (from, into) = (self.from_basis?, self.into_basis?);
        (self.compatible && from != into).then(|| format!(
            "Cost basis differs for {} on {}. The account being merged has {}, and the destination has {}. Reconcile the positions in Investments before merging.",
            self.symbol, self.date, Cents(from), Cents(into)
        ))
    }
}

struct HoldingMerge {
    overlaps: Vec<HoldingOverlap>,
    discard: BTreeMap<String, i64>,
}

impl HoldingMerge {
    fn inspect(conn: &Connection, from: i64, into: i64) -> Result<Self> {
        let overlaps = conn
            .prepare(
                "SELECT x.as_of, x.symbol, x.rowid, y.rowid, x.quantity, y.quantity,
                    x.value_cents = y.value_cents AND x.empty_snapshot = y.empty_snapshot,
                    x.cost_basis_cents, y.cost_basis_cents
             FROM holdings x JOIN holdings y USING (as_of, symbol)
             WHERE x.account_id = ?1 AND y.account_id = ?2 ORDER BY x.as_of, x.symbol",
            )?
            .query_map(params![from, into], |r| {
                let from_qty: String = r.get(4)?;
                let into_qty: String = r.get(5)?;
                Ok(HoldingOverlap {
                    date: r.get(0)?,
                    symbol: r.get(1)?,
                    from_row: r.get(2)?,
                    into_row: r.get(3)?,
                    compatible: r.get::<_, bool>(6)?
                        && crate::cost_basis::same_quantity(&from_qty, &into_qty),
                    from_basis: r.get(7)?,
                    into_basis: r.get(8)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let incompatible: BTreeSet<_> = overlaps
            .iter()
            .filter(|h| !h.compatible)
            .map(|h| &h.date)
            .collect();
        // An imported or explicitly empty snapshot describes the whole portfolio. Prefer the
        // snapshot with a reported balance, then the destination. Compatible manual positions combine.
        let mut stmt = conn.prepare(
            "WITH snapshots AS (
                 SELECT h.account_id, h.as_of, max(h.empty_snapshot OR h.source != 'manual') AS complete,
                        coalesce(b.from_holdings = 0 AND b.source != 'opening', 0) AS reported
                 FROM holdings h LEFT JOIN balances b USING (account_id, as_of)
                 WHERE h.account_id IN (?1, ?2) GROUP BY h.account_id, h.as_of
             )
             SELECT s.as_of, CASE WHEN s.reported AND NOT d.reported THEN ?2 ELSE ?1 END,
                    s.complete OR d.complete OR s.reported OR d.reported
             FROM snapshots s JOIN snapshots d USING (as_of)
             WHERE s.account_id = ?1 AND d.account_id = ?2",
        )?;
        let mut discard = BTreeMap::new();
        let mut rows = stmt.query(params![from, into])?;
        while let Some(row) = rows.next()? {
            let date = row.get(0)?;
            if row.get::<_, bool>(2)? || incompatible.contains(&date) {
                discard.insert(date, row.get(1)?);
            }
        }
        Ok(Self { overlaps, discard })
    }

    fn quantities(
        &self,
        conn: &Connection,
        from: i64,
        into: i64,
    ) -> Result<BTreeMap<String, String>> {
        let mut stmt = conn.prepare(
            "SELECT account_id, as_of, symbol, quantity FROM holdings
             WHERE account_id IN (?1, ?2) AND empty_snapshot = 0
               AND as_of = (SELECT max(as_of) FROM holdings WHERE account_id IN (?1, ?2))
             ORDER BY account_id != ?2",
        )?;
        let mut rows = stmt.query(params![from, into])?;
        let mut quantities = BTreeMap::new();
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let date: String = row.get(1)?;
            if self.discard.get(&date) != Some(&id) {
                quantities.entry(row.get(2)?).or_insert(row.get(3)?);
            }
        }
        Ok(quantities)
    }
}

fn merge_valuations(
    conn: &Connection,
    from: i64,
    into: i64,
    basis_merge: SavedBasisMerge,
) -> Result<()> {
    // A statement without a positions list does not establish that the account was empty.
    let conflict: Option<String> = conn.query_row(
        "SELECT b.as_of FROM balances b
         JOIN holdings h ON h.as_of = b.as_of AND h.account_id IN (?1, ?2) AND h.account_id != b.account_id
         LEFT JOIN balances other ON other.account_id = h.account_id AND other.as_of = h.as_of
         WHERE b.account_id IN (?1, ?2) AND b.from_holdings = 0 AND b.source != 'opening'
           AND NOT EXISTS (SELECT 1 FROM holdings own WHERE own.account_id = b.account_id AND own.as_of = b.as_of)
         GROUP BY b.account_id, b.as_of
         HAVING b.balance_cents != coalesce(other.balance_cents, sum(h.value_cents))
         ORDER BY b.as_of LIMIT 1",
        params![from, into], |r| r.get(0),
    ).optional()?;
    if let Some(date) = conflict {
        return invalid(format!(
            "The reported balance and the other account's valuation disagree on {date}. Reconcile that date before merging."
        ));
    }
    let holdings = HoldingMerge::inspect(conn, from, into)?;
    for h in &holdings.overlaps {
        if let Some(conflict) = h.basis_conflict() {
            return invalid(conflict);
        }
        if h.compatible {
            let missing = match (h.from_basis, h.into_basis) {
                (Some(basis), None) => Some((h.into_row, basis)),
                (None, Some(basis)) => Some((h.from_row, basis)),
                _ => None,
            };
            if let Some((row, basis)) = missing {
                conn.execute(
                    "UPDATE holdings SET cost_basis_cents = ?2 WHERE rowid = ?1",
                    params![row, basis],
                )?;
            }
        }
    }
    if let Some(conflict) = crate::cost_basis::merge_saved_basis(
        conn,
        from,
        into,
        &holdings.quantities(conn, from, into)?,
        basis_merge,
    )? {
        return invalid(conflict);
    }
    for (date, account) in &holdings.discard {
        conn.execute(
            "DELETE FROM holdings WHERE account_id = ?1 AND as_of = ?2",
            params![account, date],
        )?;
    }
    conn.execute(
        "UPDATE OR IGNORE holdings SET account_id = ?2 WHERE account_id = ?1",
        params![from, into],
    )?;
    conn.execute(
        "INSERT INTO balances (account_id, as_of, balance_cents, source, from_holdings)
         SELECT ?2, as_of, balance_cents, source, from_holdings FROM balances WHERE account_id = ?1
         ON CONFLICT (account_id, as_of) DO UPDATE SET
             balance_cents = excluded.balance_cents, source = excluded.source, from_holdings = 0
         WHERE (balances.from_holdings = 1 OR balances.source = 'opening')
           AND excluded.from_holdings = 0 AND excluded.source != 'opening'",
        params![from, into],
    )?;
    recompute_holdings_balances(conn, Some(into))
}

pub(crate) fn recompute_holdings_balances(conn: &Connection, account: Option<i64>) -> Result<()> {
    conn.execute(
        "UPDATE balances AS b SET balance_cents = h.total FROM (
             SELECT account_id, as_of, sum(value_cents) AS total FROM holdings JOIN balances USING (account_id, as_of)
             WHERE from_holdings = 1 AND account_id IN (SELECT id FROM accounts WHERE ?1 IS NULL OR id = ?1)
             GROUP BY account_id, as_of
             HAVING min(empty_snapshot) = max(empty_snapshot)
         ) h WHERE b.account_id = h.account_id AND b.as_of = h.as_of
               AND b.balance_cents != h.total",
        [account],
    )?;
    Ok(())
}

fn delete_account(conn: &Connection, id: i64, merge_into: Option<i64>) -> Result<()> {
    if conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM income_streams WHERE account_id = ?1)",
        [id],
        |r| r.get::<_, bool>(0),
    )? {
        return invalid(format!(
            "Reassign or remove the expected payments for account #{id} in Everyday Income before deleting it."
        ));
    }
    if conn.execute("DELETE FROM accounts WHERE id = ?1", [id])? == 0 {
        return Err(Error::Missing("That account"));
    }
    crate::import::clear_finance_placeholder(conn, id)?;
    reassign_account_references(conn, id, merge_into)
}

pub(crate) fn reassign_account_references(
    conn: &Connection,
    id: i64,
    merge_into: Option<i64>,
) -> Result<()> {
    crate::retirement::reassign_plan_accounts(conn, id, merge_into)?;
    crate::rmds::reassign_rmd_figures(conn, id, merge_into)?;
    let flow_key = format!("{}{id}", crate::returns::TRIMMED_FLOWS);
    if let Some(into) = merge_into {
        conn.execute(
            "INSERT INTO meta (key, value) SELECT ?2, value FROM meta WHERE key = ?1
             ON CONFLICT (key) DO UPDATE SET value = max(meta.value, excluded.value)",
            params![flow_key, format!("{}{into}", crate::returns::TRIMMED_FLOWS)],
        )?;
    }
    conn.execute("DELETE FROM meta WHERE key = ?1", [flow_key])?;
    if merge_into.is_none() {
        crate::cost_basis::remove_saved_basis(conn, id)?;
    }
    Ok(())
}

pub(crate) fn link_source(
    conn: &rusqlite::Connection,
    source: &str,
    source_id: &str,
    account_id: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO account_sources (source, source_account_id, account_id) VALUES (?1, ?2, ?3)
         ON CONFLICT (source, source_account_id) DO UPDATE SET account_id = excluded.account_id",
        params![source, source_id, account_id],
    )?;
    Ok(())
}
