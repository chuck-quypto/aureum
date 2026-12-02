//! Cost basis from a broker's positions download, kept per account and
//! symbol so it fills in holdings that later syncs report without a basis.

use crate::{InvestmentSummary, PlanTemplate};
use crate::{Result, Vault, invalid};
use aureum_core::{
    Cents,
    ingest::fidelity::{self, Position},
    retirement::Bucket,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const KEY: &str = "cost_basis_downloads";
const ESTIMATED_BASIS: &str = "Estimated from ";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Stored {
    as_of: String,
    positions: Vec<StoredPosition>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredPosition {
    symbol: String,
    quantity: String,
    cost_basis: Cents,
    /// Older writers omitted unreadable lots instead of marking a subtotal.
    #[serde(default)]
    complete: bool,
    /// Keep the original date when a later, unreadable download retains this lot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    downloaded: Option<String>,
    /// The date the owner typed it in, for a basis no download gave.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    entered: Option<String>,
}

/// One account in a positions download, with the Aureum account it most
/// likely is.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct BasisAccount {
    pub account_number: String,
    pub account_name: String,
    pub positions: usize,
    pub with_basis: usize,
    /// Securities for which the download gives a basis for only some of the shares.
    pub partial_symbols: Vec<String>,
    pub suggested_account_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct BasisPreview {
    pub downloaded: Option<String>,
    pub accounts: Vec<BasisAccount>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BasisLink {
    pub account_number: String,
    pub account_id: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct BasisEstimate {
    pub account_id: i64,
    pub symbol: String,
    pub cost_basis: Cents,
    pub from: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct InvestmentReport {
    #[serde(flatten)]
    pub summary: InvestmentSummary,
    pub basis_estimates: Vec<BasisEstimate>,
}

/// A basis that applies to a holding, and where it came from.
pub(crate) struct Found {
    pub cost_basis: Cents,
    pub from: String,
    pub estimated: bool,
}

pub(crate) fn normalize(symbol: &str) -> String {
    symbol.trim().trim_end_matches('*').to_ascii_uppercase()
}

fn quantity_parts(quantity: &str) -> Option<(bool, &str, &str)> {
    let q = quantity.trim();
    let (negative, q) = match q.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, q.strip_prefix('+').unwrap_or(q)),
    };
    let (whole, fraction) = q.split_once('.').unwrap_or((q, ""));
    if (whole.is_empty() && fraction.is_empty())
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let whole = whole.trim_start_matches('0');
    let fraction = fraction.trim_end_matches('0');
    Some((
        negative && !(whole.is_empty() && fraction.is_empty()),
        whole,
        fraction,
    ))
}

pub(crate) fn same_quantity(left: &str, right: &str) -> bool {
    left == right
        || quantity_parts(left)
            .zip(quantity_parts(right))
            .is_some_and(|(a, b)| a == b)
}

/// A decimal quantity in units of 10^-8.
fn units(quantity: &str) -> Option<i128> {
    let (negative, whole, fraction) = quantity_parts(quantity)?;
    if fraction.len() > 8 || whole.len() > 20 {
        return None;
    }
    let n: i128 = format!("{whole}{fraction:0<8}").parse().ok()?;
    Some(if negative { -n } else { n })
}

type SavedBasis = BTreeMap<i64, Stored>;
type HistoricalShares = BTreeMap<(i64, String, String), Option<i128>>;

fn read_saved_basis(conn: &Connection) -> Result<SavedBasis> {
    let json: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key = ?1", [KEY], |r| r.get(0))
        .optional()?;
    json.map_or_else(
        || Ok(BTreeMap::new()),
        |json| {
            serde_json::from_str(&json).map_err(|_| {
                crate::Error::Invalid("The saved cost basis could not be read.".into())
            })
        },
    )
}

fn write_saved_basis(conn: &Connection, stored: &SavedBasis) -> Result<()> {
    let json = serde_json::to_string(stored).map_err(|e| crate::Error::Invalid(e.to_string()))?;
    conn.execute(
        "UPDATE meta SET value = ?2 WHERE key = ?1",
        params![KEY, json],
    )?;
    Ok(())
}

pub(crate) fn remove_saved_basis(conn: &Connection, id: i64) -> Result<()> {
    let mut stored = read_saved_basis(conn)?;
    if stored.remove(&id).is_some() {
        write_saved_basis(conn, &stored)?;
    }
    Ok(())
}

fn historical_shares(conn: &Connection, stored: &SavedBasis) -> Result<HistoricalShares> {
    let mut historical = BTreeMap::new();
    let mut stmt = conn.prepare(
        "SELECT symbol, quantity FROM holdings WHERE account_id = ?1 AND as_of = ?2 AND empty_snapshot = 0",
    )?;
    for (&id, s) in stored {
        let dates: BTreeSet<_> = s
            .positions
            .iter()
            .filter(|p| !p.complete && p.entered.is_none())
            .map(|p| p.downloaded.as_ref().unwrap_or(&s.as_of))
            .collect();
        for date in dates {
            let mut rows = stmt.query(params![id, date])?;
            while let Some(row) = rows.next()? {
                let symbol: String = row.get(0)?;
                let quantity: String = row.get(1)?;
                historical
                    .entry((id, date.clone(), normalize(&symbol)))
                    .and_modify(|shares| *shares = None)
                    .or_insert_with(|| units(&quantity));
            }
        }
    }
    Ok(historical)
}

fn lot_totals<'a>(
    mut lots: impl Iterator<Item = &'a StoredPosition>,
) -> Option<(i128, i128, bool)> {
    let totals = lots.try_fold((0i128, 0i128, true), |(shares, basis, complete), p| {
        Some((
            shares.checked_add(units(&p.quantity)?)?,
            basis.checked_add(i128::from(p.cost_basis.0))?,
            complete && (p.complete || p.entered.is_some()),
        ))
    })?;
    (totals.0 > 0).then_some(totals)
}

fn lot_groups(stored: Stored) -> BTreeMap<String, Vec<StoredPosition>> {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for mut lot in stored.positions {
        if lot.downloaded.is_none() && lot.entered.is_none() {
            lot.downloaded = Some(stored.as_of.clone());
        }
        groups.entry(normalize(&lot.symbol)).or_default().push(lot);
    }
    groups
}

pub(crate) enum SavedBasisMerge {
    Preview,
    Apply,
    KeepDestinationOnConflict,
}

pub(crate) fn merge_saved_basis(
    conn: &Connection,
    from: i64,
    into: i64,
    quantities: &BTreeMap<String, String>,
    mode: SavedBasisMerge,
) -> Result<Option<String>> {
    let mut stored = read_saved_basis(conn)?;
    if !stored.contains_key(&from) {
        return Ok(None);
    }
    let historical = historical_shares(conn, &stored)?;
    let source = stored.remove(&from).unwrap();
    if let Some(target) = stored.remove(&into) {
        let as_of = if target.as_of.is_empty() {
            source.as_of.clone()
        } else {
            target.as_of.clone()
        };
        let mut current = BTreeMap::new();
        for (symbol, quantity) in quantities {
            current
                .entry(normalize(symbol))
                .and_modify(|q| *q = None)
                .or_insert_with(|| units(quantity));
        }
        let mut chosen = lot_groups(target);
        for (symbol, lots) in lot_groups(source) {
            let Some(kept) = chosen.get(&symbol) else {
                chosen.insert(symbol, lots);
                continue;
            };
            let quantity = current.get(&symbol).copied().flatten();
            let quality = |id, rows: &[StoredPosition]| {
                let (shares, basis, complete) = lot_totals(rows.iter())?;
                let observed = historical.get(&(
                    id,
                    rows[0].downloaded.clone().unwrap_or_default(),
                    symbol.clone(),
                ));
                let confirmed = complete || observed == Some(&Some(shares));
                let exact = quantity == Some(shares) && (confirmed || observed.is_none());
                let entered = rows.iter().any(|p| p.entered.is_some());
                Some(((exact, confirmed, entered), shares, basis))
            };
            let left = quality(from, &lots);
            let right = quality(into, kept);
            if let (
                Some(((left_exact, left_complete, _), left_shares, left_basis)),
                Some(((right_exact, right_complete, _), right_shares, right_basis)),
            ) = (left, right)
                && ((left_exact && right_exact)
                    || (quantity.is_none()
                        && left_complete
                        && right_complete
                        && left_shares == right_shares))
                && left_basis != right_basis
            {
                if matches!(mode, SavedBasisMerge::KeepDestinationOnConflict) {
                    continue;
                }
                return Ok(Some(format!(
                    "Saved cost basis differs for {symbol}. Reconcile the two records in Investments before merging."
                )));
            }
            if left.map(|(rank, _, _)| rank) > right.map(|(rank, _, _)| rank) {
                chosen.insert(symbol, lots);
            }
        }
        stored.insert(
            into,
            Stored {
                as_of,
                positions: chosen.into_values().flatten().collect(),
            },
        );
    } else {
        stored.insert(into, source);
    }
    if !matches!(mode, SavedBasisMerge::Preview) {
        write_saved_basis(conn, &stored)?;
    }
    Ok(None)
}

/// Distinctive lowercase words of an account name, such as "roth" or "sandra".
fn words(name: &str) -> Vec<String> {
    const COMMON: &[&str] = &[
        "account",
        "brokerage",
        "the",
        "and",
        "llc",
        "inc",
        "fidelity",
    ];
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .map(str::to_ascii_lowercase)
        .filter(|w| {
            w.len() >= 3 && !w.bytes().all(|b| b.is_ascii_digit()) && !COMMON.contains(&w.as_str())
        })
        .collect()
}

#[derive(Default)]
struct DownloadAccount<'a> {
    name: &'a str,
    rows: Vec<&'a Position>,
    unreadable: BTreeSet<String>,
    unreadable_rows: usize,
}

fn by_account(parsed: &fidelity::Positions) -> BTreeMap<&str, DownloadAccount<'_>> {
    let mut map: BTreeMap<_, DownloadAccount<'_>> = BTreeMap::new();
    for p in &parsed.positions {
        let account = map.entry(p.account_number.as_str()).or_default();
        account.name = &p.account_name;
        account.rows.push(p);
    }
    for lot in &parsed.unreadable_lots {
        let account = map.entry(lot.account_number.as_str()).or_default();
        account.name = &lot.account_name;
        account.unreadable.insert(normalize(&lot.symbol));
        account.unreadable_rows += 1;
    }
    map
}

fn by_symbol<'a>(rows: &[&'a Position]) -> BTreeMap<String, Vec<&'a Position>> {
    let mut grouped = BTreeMap::<_, Vec<_>>::new();
    for &p in rows {
        grouped.entry(normalize(&p.symbol)).or_default().push(p);
    }
    grouped
}

impl Vault {
    fn stored_basis(&self) -> Result<BTreeMap<i64, Stored>> {
        Ok(self
            .meta_get(KEY)?
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default())
    }

    /// The investment figures used in the app and tax estimates.
    pub fn investment_report(&self) -> Result<InvestmentReport> {
        let mut summary = self.investments()?;
        let mut basis_estimates = Vec::new();
        for h in &mut summary.holdings {
            if let Some(from) = h
                .basis_from
                .as_deref()
                .and_then(|source| source.strip_prefix(ESTIMATED_BASIS))
                && let Some(cost_basis) = h.cost_basis.take()
            {
                basis_estimates.push(BasisEstimate {
                    account_id: h.account_id,
                    symbol: h.symbol.clone(),
                    cost_basis,
                    from: from.to_owned(),
                });
                h.basis_from = None;
                h.gain = None;
            }
        }
        summary.known_cost_basis = summary.holdings.iter().filter_map(|h| h.cost_basis).sum();
        summary.known_gain = summary.holdings.iter().filter_map(|h| h.gain).sum();
        summary.holdings_without_basis += basis_estimates.len() as i64;
        Ok(InvestmentReport {
            summary,
            basis_estimates,
        })
    }

    /// Draft an account's gain assumption from holdings with confirmed basis.
    pub fn retirement_draft(&self) -> Result<PlanTemplate> {
        self.retirement_draft_with_spending(None)
    }

    pub(crate) fn retirement_draft_with_spending(
        &self,
        starter_spending: Option<Cents>,
    ) -> Result<PlanTemplate> {
        let mut draft = self.retirement_template_with_spending(starter_spending)?;
        let report = self.investment_report()?;
        let estimated: BTreeSet<_> = report
            .basis_estimates
            .iter()
            .map(|h| h.account_id)
            .collect();
        for account in &mut draft.plan.accounts {
            if account.bucket != Bucket::Taxable || !estimated.contains(&account.account_id) {
                continue;
            }
            let mut value = Cents::ZERO;
            let mut basis = Cents::ZERO;
            for h in report
                .summary
                .holdings
                .iter()
                .filter(|h| h.account_id == account.account_id)
            {
                if let Some(cost) = h.cost_basis {
                    value += h.value;
                    basis += cost;
                }
            }
            account.gain_percent = (value.0 > 0).then(|| {
                let gain = 100.0 * (value - basis).0 as f64 / value.0 as f64;
                (gain.clamp(0.0, 100.0) * 10.0).round() / 10.0
            });
            draft.notes.push(format!(
                "Share counts changed in {}. Confirm the cost basis in Investments or enter a gain percentage for this account.",
                account.name
            ));
        }
        Ok(draft)
    }

    /// Reads a Fidelity Positions download and matches its accounts to
    /// Aureum accounts by their holdings. Changes nothing.
    pub fn cost_basis_preview(&self, text: &str) -> Result<BasisPreview> {
        let parsed = fidelity::parse_positions(text).map_err(|e| crate::Error::Invalid(e.0))?;
        let holdings = self.investments()?.holdings;
        let candidates: Vec<(i64, String)> = self
            .accounts()?
            .into_iter()
            .filter(|a| {
                !a.archived
                    && aureum_core::ingest::AccountKind::parse(&a.kind)
                        .is_some_and(aureum_core::ingest::AccountKind::is_investment)
            })
            .map(|a| (a.id, a.name))
            .collect();
        let mut accounts: Vec<_> = by_account(&parsed)
            .into_iter()
            .map(|(number, account)| {
                let rows = account.rows;
                let digits: String = number
                    .chars()
                    .rev()
                    .take(4)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                let fidelity_words = words(account.name);
                let symbols = by_symbol(&rows);
                // A name or a shared fund alone is too weak a sign.
                let mut best_score = 2;
                let mut suggested_account_id = None;
                for (id, name) in &candidates {
                    let held: Vec<_> = holdings.iter().filter(|h| h.account_id == *id).collect();
                    let mut score = 0;
                    if digits.len() == 4
                        && digits.bytes().all(|b| b.is_ascii_digit())
                        && name.contains(&digits)
                    {
                        score += 100;
                    }
                    let theirs = words(name);
                    score +=
                        2 * fidelity_words.iter().filter(|w| theirs.contains(w)).count() as i64;
                    for (symbol, lots) in &symbols {
                        if let Some(h) = held.iter().find(|h| normalize(&h.symbol) == *symbol) {
                            let quantity = lots
                                .iter()
                                .try_fold(0i128, |q, p| q.checked_add(units(&p.quantity)?));
                            score += if !account.unreadable.contains(symbol)
                                && quantity.is_some()
                                && units(&h.quantity) == quantity
                            {
                                3
                            } else {
                                1
                            };
                        }
                    }
                    if score > best_score {
                        best_score = score;
                        suggested_account_id = Some(*id);
                    } else if score == best_score {
                        suggested_account_id = None;
                    }
                }
                let mut partial_symbols = account.unreadable;
                partial_symbols.extend(symbols.into_iter().filter_map(|(symbol, lots)| {
                    let known = lots.iter().filter(|p| p.cost_basis.is_some()).count();
                    (known > 0 && known < lots.len()).then_some(symbol)
                }));
                BasisAccount {
                    account_number: number.into(),
                    account_name: account.name.to_owned(),
                    positions: rows.len() + account.unreadable_rows,
                    with_basis: rows.iter().filter(|p| p.cost_basis.is_some()).count(),
                    partial_symbols: partial_symbols.into_iter().collect(),
                    suggested_account_id,
                }
            })
            .collect();
        let mut counts = BTreeMap::new();
        for id in accounts.iter().filter_map(|a| a.suggested_account_id) {
            *counts.entry(id).or_insert(0) += 1;
        }
        for a in &mut accounts {
            a.suggested_account_id = a.suggested_account_id.filter(|id| counts[id] == 1);
        }
        Ok(BasisPreview {
            downloaded: parsed.downloaded,
            accounts,
        })
    }

    /// Keeps the cost basis of each linked account in the download,
    /// replacing what an earlier download gave that account. Returns how
    /// many positions now have a basis.
    pub fn save_cost_basis(
        &mut self,
        text: &str,
        as_of: &str,
        links: &[BasisLink],
    ) -> Result<usize> {
        crate::check_date(as_of)?;
        let parsed = fidelity::parse_positions(text).map_err(|e| crate::Error::Invalid(e.0))?;
        let as_of = parsed
            .downloaded
            .clone()
            .unwrap_or_else(|| as_of.to_owned());
        let mut stored = self.stored_basis()?;
        let grouped = by_account(&parsed);
        let mut saved = 0;
        let mut destinations = BTreeSet::new();
        for link in links {
            if !destinations.insert(link.account_id) {
                return invalid("Choose a different Aureum account for each Fidelity account.");
            }
            let Some(account) = grouped.get(link.account_number.as_str()) else {
                return invalid(format!(
                    "Account {} is not in the download.",
                    link.account_number
                ));
            };
            self.account(link.account_id)?;
            // A partial download cannot replace a complete owner-entered basis.
            let positions: Vec<StoredPosition> = by_symbol(&account.rows)
                .into_iter()
                .filter(|(symbol, lots)| {
                    !account.unreadable.contains(symbol)
                        && lots.iter().all(|p| p.cost_basis.is_some())
                })
                .flat_map(|(_, lots)| lots)
                .filter_map(|p| {
                    Some(StoredPosition {
                        symbol: p.symbol.clone(),
                        quantity: p.quantity.clone(),
                        cost_basis: p.cost_basis?,
                        complete: true,
                        downloaded: Some(as_of.clone()),
                        entered: None,
                    })
                })
                .collect();
            saved += positions.len();
            let replaced: BTreeSet<_> = positions.iter().map(|p| normalize(&p.symbol)).collect();
            let mut positions = positions;
            if let Some(old) = stored.get(&link.account_id) {
                for p in &old.positions {
                    let symbol = normalize(&p.symbol);
                    if !replaced.contains(&symbol)
                        && (p.entered.is_some() || account.unreadable.contains(&symbol))
                    {
                        let mut kept = p.clone();
                        if kept.entered.is_none() && kept.downloaded.is_none() {
                            kept.downloaded = Some(old.as_of.clone());
                        }
                        positions.push(kept);
                    }
                }
            }
            stored.insert(
                link.account_id,
                Stored {
                    as_of: as_of.clone(),
                    positions,
                },
            );
        }
        let json =
            serde_json::to_string(&stored).map_err(|e| crate::Error::Invalid(e.to_string()))?;
        self.meta_set(KEY, &json)?;
        Ok(saved)
    }

    /// Records a cost basis the owner typed in for a holding no source
    /// gives one for, at its current share count.
    pub fn set_cost_basis(
        &mut self,
        account_id: i64,
        symbol: &str,
        quantity: &str,
        cost_basis: Cents,
    ) -> Result<()> {
        self.account(account_id)?;
        if units(quantity).is_none_or(|q| q <= 0) {
            return invalid("The holding has no share count to attach a cost basis to.");
        }
        // Zero is real for shares inherited or bought long ago at a tiny price.
        if cost_basis.0 < 0 {
            return invalid("Enter a cost basis of zero or more.");
        }
        let mut stored = self.stored_basis()?;
        let entry = stored.entry(account_id).or_default();
        let symbol = normalize(symbol);
        entry.positions.retain(|p| normalize(&p.symbol) != symbol);
        entry.positions.push(StoredPosition {
            symbol,
            quantity: quantity.trim().to_owned(),
            cost_basis,
            complete: true,
            downloaded: None,
            entered: Some(crate::today()),
        });
        let json =
            serde_json::to_string(&stored).map_err(|e| crate::Error::Invalid(e.to_string()))?;
        self.meta_set(KEY, &json)
    }

    /// Looks up saved cost bases for holdings that came without one.
    pub(crate) fn basis_lookup(&self) -> Result<impl Fn(i64, &str, &str) -> Option<Found>> {
        let stored = self.stored_basis()?;
        // A legacy subtotal can be corroborated by the holding on the download
        // date. Otherwise it is only usable for the exact number of shares it covers.
        let historical = historical_shares(&self.conn, &stored)?;
        Ok(move |account_id: i64, symbol: &str, quantity: &str| {
            let s = stored.get(&account_id)?;
            let symbol = normalize(symbol);
            let mut lots = s
                .positions
                .iter()
                .filter(|p| normalize(&p.symbol) == symbol)
                .peekable();
            let first = *lots.peek()?;
            let date = first.downloaded.as_ref().unwrap_or(&s.as_of);
            let (then, basis, complete) = lot_totals(lots)?;
            let now = units(quantity)?;
            if now <= 0 {
                return None;
            }
            if !complete {
                match historical.get(&(account_id, date.clone(), symbol)) {
                    Some(shares) if *shares != Some(then) => return None,
                    None if now != then => return None,
                    _ => {}
                }
            }
            let scaled = if now == then {
                basis
            } else {
                basis.checked_mul(now)?.checked_add(then / 2)? / then
            };
            let from = match &first.entered {
                Some(date) => format!("Entered by you, {date}"),
                None => format!("Fidelity download, {date}"),
            };
            Some(Found {
                cost_basis: Cents(i64::try_from(scaled).ok()?),
                estimated: now != then,
                from: if now == then {
                    from
                } else {
                    format!("{ESTIMATED_BASIS}{from}")
                },
            })
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn quantities_in_units() {
        assert_eq!(super::units("1200.125"), Some(120_012_500_000));
        assert_eq!(super::units("10"), Some(1_000_000_000));
        assert_eq!(super::units("1e3"), None);
        assert_eq!(super::normalize(" spaxx** "), "SPAXX");
    }
}
