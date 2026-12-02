use crate::{
    Result, Vault, check_date,
    import::{OFX_ESTIMATE, OFX_LEDGER},
    invalid,
};
use aureum_core::{
    Cents,
    allocation::{Policy, ValuedHolding, holding_class},
    asset_classes,
    cockpit::{HarvestAcquisition, HarvestHolding, HarvestSnapshot, RebalanceSnapshot},
    harvesting,
    ingest::AccountKind,
    investment_activity,
    retirement::Bucket,
};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

const POLICY_KEY: &str = "allocation_policy";

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct HoldingRow {
    pub account_id: i64,
    pub account: String,
    pub tax_treatment: String,
    pub as_of: String,
    pub symbol: String,
    /// The symbol as an allocation security id (letters, digits, `-_.:`).
    pub security_id: String,
    pub name: Option<String>,
    pub quantity: String,
    pub price: Option<String>,
    pub value: Cents,
    pub cost_basis: Option<Cents>,
    pub gain: Option<Cents>,
    /// Where a basis the sync did not send came from.
    pub basis_from: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct HoldingInput {
    pub symbol: String,
    #[serde(default)]
    pub name: Option<String>,
    pub quantity: String,
    #[serde(default)]
    pub price: Option<String>,
    pub value: Cents,
    #[serde(default)]
    pub cost_basis: Option<Cents>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct InvestmentSummary {
    pub holdings: Vec<HoldingRow>,
    pub total_value: Cents,
    /// Sum of cost basis where known.
    pub known_cost_basis: Cents,
    /// Sum of gains for holdings with a known cost basis.
    pub known_gain: Cents,
    pub holdings_without_basis: i64,
    /// Accounts whose balances and positions cannot be reconciled from the available cash data.
    pub valuation_warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct AllocationRow {
    pub class_id: String,
    pub name: String,
    pub value: Cents,
    /// Two decimals, e.g. "42.17".
    pub actual_percent: String,
    pub target_percent: Option<String>,
    /// Value minus target value; positive means over target.
    pub drift: Option<Cents>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct AllocationReport {
    pub total: Cents,
    pub rows: Vec<AllocationRow>,
    /// Symbols with no asset class in the policy.
    pub unclassified: Vec<String>,
    /// The class each held security landed in, and why.
    pub securities: Vec<SecurityClass>,
    pub by_account: Vec<Breakdown>,
    pub by_tax_treatment: Vec<Breakdown>,
    pub concentration: Concentration,
    /// Stocks, bonds and cash against the owner's broad target.
    pub mix: Vec<AllocationRow>,
}

const MIX_KEY: &str = "allocation_mix_target";

/// The owner's broad target, percentages with two decimals adding to 100.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct MixTarget {
    pub stocks: String,
    pub bonds: String,
    pub cash: String,
}

/// How much of the portfolio sits in a few positions.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Concentration {
    /// The ten largest securities across all accounts.
    pub largest: Vec<Position>,
    /// Share of the ten largest together, two decimals.
    pub top_ten_percent: String,
    /// Share held in individual company stocks rather than funds.
    pub single_stocks_value: Cents,
    pub single_stocks_percent: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Position {
    pub symbol: String,
    pub name: Option<String>,
    pub value: Cents,
    pub percent: String,
    pub single_stock: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SecurityClass {
    pub security_id: String,
    pub symbol: String,
    pub name: Option<String>,
    pub value: Cents,
    pub class_id: Option<String>,
    /// "Your choice", or how the bundled map guessed it.
    pub basis: Option<String>,
}

/// One account's or one tax treatment's value split by asset class.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Breakdown {
    pub key: String,
    pub name: String,
    pub total: Cents,
    /// Share of all investments, two decimals.
    pub percent_of_total: String,
    pub classes: Vec<ClassShare>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ClassShare {
    pub class_id: String,
    pub value: Cents,
    /// Share of this breakdown's total, two decimals.
    pub percent: String,
}

pub(crate) fn security_id(symbol: &str) -> String {
    let id: String = symbol
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "-_.:".contains(c) {
                c
            } else {
                '-'
            }
        })
        .take(120)
        .collect();
    if id.is_empty() { "unknown".into() } else { id }
}

fn percent_of(part: i128, whole: i128) -> String {
    if whole == 0 {
        return "0.00".into();
    }
    // Basis points, rounded half away from zero.
    let bp = (part * 10_000 * 2 + whole.signum() * whole) / (2 * whole);
    let sign = if bp < 0 { "-" } else { "" };
    format!("{sign}{}.{:02}", bp.abs() / 100, bp.abs() % 100)
}

fn add_to(list: &mut Vec<Breakdown>, key: &str, name: &str, class_id: &str, value: Cents) {
    let i = match list.iter().position(|b| b.key == key) {
        Some(i) => i,
        None => {
            list.push(Breakdown {
                key: key.into(),
                name: name.into(),
                total: Cents::ZERO,
                percent_of_total: "0.00".into(),
                classes: Vec::new(),
            });
            list.len() - 1
        }
    };
    let b = &mut list[i];
    b.total += value;
    match b.classes.iter_mut().find(|c| c.class_id == class_id) {
        Some(c) => c.value += value,
        None => b.classes.push(ClassShare {
            class_id: class_id.into(),
            value,
            percent: "0.00".into(),
        }),
    }
}

fn tax_name(treatment: &str) -> String {
    match treatment {
        "taxable" => "Taxable",
        "traditional" => "Traditional (pre-tax)",
        "roth" => "Roth",
        "hsa" => "HSA",
        other => other,
    }
    .into()
}

fn basis_points(percent: &str) -> i128 {
    Cents::parse(percent).map(|c| i128::from(c.0)).unwrap_or(0)
}

impl Vault {
    /// The latest holdings snapshot of every investable account. Income
    /// streams such as deferred compensation are left out.
    pub fn investments(&self) -> Result<InvestmentSummary> {
        let (holdings, valuation_warnings) = self.current_valued_holdings()?;
        let lookup = self.basis_lookup()?;
        let holdings: Vec<HoldingRow> = holdings
            .into_iter()
            .map(|mut h| {
                if h.cost_basis.is_none() {
                    if let Some(found) = lookup(h.account_id, &h.symbol, &h.quantity) {
                        h.cost_basis = Some(found.cost_basis);
                        h.basis_from = Some(found.from);
                    } else if asset_classes::guess(&h.symbol, h.name.as_deref())
                        .is_some_and(|(class, _)| class == asset_classes::MONEY_MARKET)
                    {
                        // Cash and money market funds hold their value.
                        h.cost_basis = Some(h.value);
                        h.basis_from = Some("Cash, at its value".into());
                    }
                }
                h.gain = h.cost_basis.map(|c| h.value - c);
                h
            })
            .collect();
        Ok(InvestmentSummary {
            total_value: holdings.iter().map(|h| h.value).sum(),
            known_cost_basis: holdings.iter().filter_map(|h| h.cost_basis).sum(),
            known_gain: holdings.iter().filter_map(|h| h.gain).sum(),
            holdings_without_basis: holdings.iter().filter(|h| h.cost_basis.is_none()).count()
                as i64,
            valuation_warnings,
            holdings,
        })
    }

    fn current_holdings(&self) -> Result<Vec<HoldingRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT account_id, account_name, tax_treatment, as_of, symbol, name, quantity,
                    price, value_cents, cost_basis_cents
             FROM current_holdings WHERE empty_snapshot = 0
             ORDER BY account_name, account_id, value_cents DESC",
        )?;
        Ok(stmt
            .query_map([], |r| {
                let value = Cents(r.get(8)?);
                let cost_basis = r.get::<_, Option<i64>>(9)?.map(Cents);
                let symbol: String = r.get(4)?;
                Ok(HoldingRow {
                    account_id: r.get(0)?,
                    account: r.get(1)?,
                    tax_treatment: r.get(2)?,
                    as_of: r.get(3)?,
                    security_id: security_id(&symbol),
                    symbol,
                    name: r.get(5)?,
                    quantity: r.get(6)?,
                    price: r.get(7)?,
                    value,
                    cost_basis,
                    gain: None,
                    basis_from: None,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    fn current_valued_holdings(&self) -> Result<(Vec<HoldingRow>, Vec<String>)> {
        let mut holdings = self.current_holdings()?;
        let (cash, valuation_warnings) = self.uninvested_cash()?;
        holdings.extend(cash);
        Ok((holdings, valuation_warnings))
    }

    pub fn harvest_snapshot(&self, as_of: &str) -> Result<HarvestSnapshot> {
        let start = harvesting::recent_acquisition_start(as_of)
            .map_err(|_| crate::Error::Invalid("Use a valid YYYY-MM-DD preview date.".into()))?;
        let lookup = self.basis_lookup()?;
        let holdings = self
            .current_holdings()?
            .into_iter()
            .filter(|h| {
                h.tax_treatment == "taxable"
                    && h.as_of.as_str() <= as_of
                    && !h.quantity.starts_with('-')
                    && !h.value.is_negative()
            })
            .map(|h| {
                let cost_basis = h.cost_basis.or_else(|| {
                    lookup(h.account_id, &h.symbol, &h.quantity)
                        .filter(|found| !found.estimated)
                        .map(|found| found.cost_basis)
                });
                HarvestHolding {
                    account_name: h.account,
                    symbol: h.symbol,
                    cost_basis,
                    market_value: h.value,
                }
            })
            .collect();
        let mut stmt = self.conn.prepare(
            "SELECT t.date, a.name, t.raw_json
             FROM transactions t JOIN accounts a ON a.id = t.account_id
             WHERE t.date BETWEEN ?1 AND ?2 AND t.pending = 0 AND t.raw_json IS NOT NULL",
        )?;
        let mut rows = stmt.query(params![start, as_of])?;
        let mut acquisitions = Vec::new();
        while let Some(row) = rows.next()? {
            let date: String = row.get(0)?;
            let raw: String = row.get(2)?;
            if let Ok(raw) = serde_json::from_str(&raw)
                && let Some((symbol, date)) = investment_activity::imported_acquisition(&raw, &date)
            {
                acquisitions.push(HarvestAcquisition {
                    account_name: row.get(1)?,
                    symbol,
                    as_of: date.to_owned(),
                });
            }
        }
        Ok(HarvestSnapshot {
            as_of: as_of.into(),
            holdings,
            acquisitions,
        })
    }

    pub fn rebalance_snapshot(&self) -> Result<RebalanceSnapshot> {
        let policy = self.allocation_policy()?;
        let (holdings, warnings) = self.current_valued_holdings()?;
        let with_holdings: HashSet<_> = holdings.iter().map(|holding| holding.account_id).collect();
        let mut incomplete_holdings = !warnings.is_empty();
        let accounts = self
            .accounts()?
            .into_iter()
            .filter(|account| !account.archived)
            .filter_map(|account| {
                let has_holdings = with_holdings.contains(&account.id);
                let kind = match AccountKind::parse(&account.kind)? {
                    AccountKind::Other if has_holdings => AccountKind::Brokerage,
                    AccountKind::Other if account.tax_treatment != "taxable" => AccountKind::Other,
                    kind @ (AccountKind::Checking
                    | AccountKind::Savings
                    | AccountKind::Cash
                    | AccountKind::Brokerage
                    | AccountKind::Retirement) => kind,
                    _ => return None,
                };
                let bucket = crate::retirement::bucket(kind, &account.tax_treatment);
                if bucket != Bucket::Cash
                    && !has_holdings
                    && account.balance.is_some_and(|balance| balance > Cents::ZERO)
                {
                    incomplete_holdings = true;
                }
                Some((account.id, (bucket, account.balance)))
            })
            .collect();
        Ok(RebalanceSnapshot {
            accounts,
            policy,
            holdings: holdings
                .into_iter()
                .map(|holding| ValuedHolding {
                    account_id: holding.account_id,
                    security_id: holding.security_id,
                    symbol: holding.symbol,
                    name: holding.name,
                    value: holding.value,
                })
                .collect(),
            as_of: crate::today(),
            incomplete_holdings,
        })
    }

    /// A "Cash" row for each account whose latest balance exceeds its
    /// holdings by more than a dollar, since some brokerages report the
    /// uninvested cash only in the balance.
    fn uninvested_cash(&self) -> Result<(Vec<HoldingRow>, Vec<String>)> {
        let mut stmt = self.conn.prepare(
            "SELECT h.account_id, h.account_name, h.tax_treatment, h.as_of, b.as_of,
                    b.balance_cents, sum(h.value_cents), b.source, min(h.source = 'ofx')
             FROM current_holdings h JOIN balances b ON b.account_id = h.account_id
               AND b.as_of = (SELECT max(as_of) FROM balances WHERE account_id = h.account_id)
             WHERE b.from_holdings = 0
             GROUP BY h.account_id ORDER BY h.account_name, h.account_id",
        )?;
        let mut snapshots = stmt.query([])?;
        let mut out = Vec::new();
        let mut warnings = Vec::new();
        while let Some(row) = snapshots.next()? {
            let id: i64 = row.get(0)?;
            let account: String = row.get(1)?;
            let positions_as_of: String = row.get(3)?;
            let as_of: String = row.get(4)?;
            let balance_source: String = row.get(7)?;
            let ofx_positions: bool = row.get(8)?;
            if balance_source == "ofx" && ofx_positions {
                warnings.push(format!("{account} (#{id}) has an older OFX balance on {as_of} that could be a cash estimate or a ledger balance. Re-import a ledger balance or confirm the amount in Accounts."));
                continue;
            }
            if balance_source == OFX_ESTIMATE && (!ofx_positions || as_of != positions_as_of) {
                warnings.push(format!("{account} (#{id}) has an OFX cash estimate for a different holdings snapshot on {as_of}. Cash could not be estimated for {positions_as_of}."));
                continue;
            }
            if crate::import::day_number(&as_of)
                .abs_diff(crate::import::day_number(&positions_as_of))
                > 7
            {
                warnings.push(format!("{account} (#{id}) has holdings dated {positions_as_of} and a balance dated {as_of}. The dates are too far apart to estimate cash."));
                continue;
            }
            let extra = Cents(row.get(5)?)
                .checked_sub(Cents(row.get(6)?))
                .ok_or_else(|| {
                    crate::Error::Invalid("Investment cash is too large to calculate.".into())
                })?;
            if extra.0 > 100 {
                out.push(HoldingRow {
                    account_id: id,
                    account,
                    tax_treatment: row.get(2)?,
                    as_of,
                    symbol: "Cash".into(),
                    security_id: "Cash".into(),
                    name: Some("Balance not in any holding".into()),
                    quantity: "0".into(),
                    price: None,
                    value: extra,
                    cost_basis: None,
                    gain: None,
                    basis_from: None,
                });
            } else if extra.is_negative()
                && as_of == positions_as_of
                && ofx_positions
                && matches!(balance_source.as_str(), OFX_ESTIMATE | OFX_LEDGER)
            {
                // Older OFX imports stored the net total without the signed cash line.
                warnings.push(format!("{account} (#{id}) has an OFX balance below its positions on {as_of}. Re-import the statement to include any reported cash debit."));
            }
        }
        Ok((out, warnings))
    }

    /// Replaces an account's holdings on `as_of` with `rows`, entered by hand,
    /// and records their total as the account balance on that date.
    pub fn set_holdings(
        &mut self,
        account_id: i64,
        as_of: &str,
        rows: Vec<HoldingInput>,
    ) -> Result<()> {
        if rows.is_empty() {
            return invalid("Enter at least one holding to save the snapshot.");
        }
        check_date(as_of)?;
        self.account(account_id)?;
        let mut symbols = HashSet::new();
        for row in &rows {
            let symbol = row.symbol.trim();
            if symbol.is_empty() {
                return invalid("Each holding needs a symbol or name.");
            }
            if !symbols.insert(symbol) {
                return invalid("Enter each holding symbol only once per account snapshot.");
            }
        }
        let tx = self.tx()?;
        tx.execute(
            "DELETE FROM holdings WHERE account_id = ?1 AND as_of = ?2",
            params![account_id, as_of],
        )?;
        let mut total = Cents::ZERO;
        for row in &rows {
            tx.execute(
                "INSERT INTO holdings (account_id, as_of, symbol, name, quantity, price,
                        value_cents, cost_basis_cents, source)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'manual')",
                params![
                    account_id,
                    as_of,
                    row.symbol.trim(),
                    row.name,
                    row.quantity,
                    row.price,
                    row.value.0,
                    row.cost_basis.map(|c| c.0)
                ],
            )?;
            total += row.value;
        }
        tx.execute(
            "INSERT INTO balances (account_id, as_of, balance_cents, source, from_holdings)
             VALUES (?1, ?2, ?3, 'manual', 1)
             ON CONFLICT (account_id, as_of) DO UPDATE SET
                balance_cents = excluded.balance_cents, source = 'manual', from_holdings = 1",
            params![account_id, as_of, total.0],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The saved policy, or one with the bundled asset classes and no targets.
    pub fn allocation_policy(&self) -> Result<Policy> {
        let mut policy: Policy = self
            .meta_get(POLICY_KEY)?
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default();
        if policy.classes.is_empty() {
            policy.classes = asset_classes::default_classes();
        }
        Ok(policy)
    }

    pub fn set_allocation_policy(&mut self, policy: &Policy) -> Result<()> {
        let securities: Vec<String> = self
            .investments()?
            .holdings
            .iter()
            .map(|h| h.security_id.clone())
            .chain(policy.mappings.iter().map(|m| m.security_id.clone()))
            .chain(policy.overrides.iter().map(|m| m.security_id.clone()))
            .collect();
        aureum_core::allocation::validate(policy, &securities).map_err(|code| {
            crate::Error::Invalid(format!("The allocation policy was not accepted ({code})."))
        })?;
        let json =
            serde_json::to_string(policy).map_err(|e| crate::Error::Invalid(e.to_string()))?;
        self.meta_set(POLICY_KEY, &json)
    }

    /// Current value by asset class against the policy's targets, for the
    /// household, each account and each tax treatment. Holdings the owner has
    /// not classified fall back to the bundled asset-class map.
    pub fn allocation(&self) -> Result<AllocationReport> {
        let policy = self.allocation_policy()?;
        let summary = self.investments()?;
        let class_of = |h: &HoldingRow| -> (Option<String>, Option<String>) {
            let (id, basis) = holding_class(&policy, &h.security_id, &h.symbol, h.name.as_deref());
            (id.map(str::to_owned), basis.map(str::to_owned))
        };
        let mut rows: Vec<AllocationRow> = policy
            .classes
            .iter()
            .map(|c| AllocationRow {
                class_id: c.id.clone(),
                name: c.name.clone(),
                value: Cents::ZERO,
                actual_percent: "0.00".into(),
                target_percent: policy
                    .targets
                    .iter()
                    .find(|t| t.class_id == c.id)
                    .map(|t| t.percent.clone()),
                drift: None,
            })
            .collect();
        let mut unclassified = Vec::new();
        let mut unclassified_value = Cents::ZERO;
        let mut securities: Vec<SecurityClass> = Vec::new();
        let mut by_account: Vec<Breakdown> = Vec::new();
        let mut by_tax: Vec<Breakdown> = Vec::new();
        for h in &summary.holdings {
            let (class_id, basis) = class_of(h);
            let bucket = class_id.clone().unwrap_or_else(|| "unclassified".into());
            match rows
                .iter_mut()
                .find(|r| Some(&r.class_id) == class_id.as_ref())
            {
                Some(row) => row.value += h.value,
                None => {
                    unclassified_value += h.value;
                    if !unclassified.contains(&h.symbol) {
                        unclassified.push(h.symbol.clone());
                    }
                }
            }
            match securities
                .iter_mut()
                .find(|s| s.security_id == h.security_id)
            {
                Some(s) => s.value += h.value,
                None => securities.push(SecurityClass {
                    security_id: h.security_id.clone(),
                    symbol: h.symbol.clone(),
                    name: h.name.clone(),
                    value: h.value,
                    class_id,
                    basis,
                }),
            }
            add_to(
                &mut by_account,
                &h.account_id.to_string(),
                &h.account,
                &bucket,
                h.value,
            );
            add_to(
                &mut by_tax,
                &h.tax_treatment,
                &tax_name(&h.tax_treatment),
                &bucket,
                h.value,
            );
        }
        if !unclassified.is_empty() {
            rows.push(AllocationRow {
                class_id: "unclassified".into(),
                name: "Unclassified".into(),
                value: unclassified_value,
                actual_percent: "0.00".into(),
                target_percent: None,
                drift: None,
            });
        }
        let total = summary.total_value;
        for row in &mut rows {
            row.actual_percent = percent_of(i128::from(row.value.0), i128::from(total.0));
            row.drift = row.target_percent.as_deref().map(|p| {
                let target = i128::from(total.0) * basis_points(p) / 10_000;
                Cents(row.value.0 - target as i64)
            });
        }
        for b in by_account.iter_mut().chain(by_tax.iter_mut()) {
            b.percent_of_total = percent_of(i128::from(b.total.0), i128::from(total.0));
            for c in &mut b.classes {
                c.percent = percent_of(i128::from(c.value.0), i128::from(b.total.0));
            }
            b.classes.sort_by_key(|c| -c.value.0);
        }
        by_account.sort_by_key(|b| -b.total.0);
        by_tax.sort_by_key(|b| -b.total.0);
        securities.sort_by_key(|s| -s.value.0);
        let single = |s: &SecurityClass| {
            matches!(
                asset_classes::guess(&s.symbol, s.name.as_deref()),
                Some((_, asset_classes::Basis::Company))
            )
        };
        let largest: Vec<Position> = securities
            .iter()
            .take(10)
            .map(|s| Position {
                symbol: s.symbol.clone(),
                name: s.name.clone(),
                value: s.value,
                percent: percent_of(i128::from(s.value.0), i128::from(total.0)),
                single_stock: single(s),
            })
            .collect();
        let top: Cents = largest.iter().map(|p| p.value).sum();
        let single_stocks_value: Cents = securities
            .iter()
            .filter(|s| single(s))
            .map(|s| s.value)
            .sum();
        let concentration = Concentration {
            top_ten_percent: percent_of(i128::from(top.0), i128::from(total.0)),
            single_stocks_percent: percent_of(
                i128::from(single_stocks_value.0),
                i128::from(total.0),
            ),
            single_stocks_value,
            largest,
        };
        let mix = self.mix(&rows)?;
        Ok(AllocationReport {
            total,
            rows,
            unclassified,
            securities,
            by_account,
            by_tax_treatment: by_tax,
            concentration,
            mix,
        })
    }

    pub fn mix_target(&self) -> Result<Option<MixTarget>> {
        Ok(self
            .meta_get(MIX_KEY)?
            .and_then(|json| serde_json::from_str(&json).ok()))
    }

    pub fn set_mix_target(&mut self, target: &MixTarget) -> Result<()> {
        let parts = [&target.stocks, &target.bonds, &target.cash];
        let mut sum = 0i64;
        for p in parts {
            match Cents::parse(p.trim()) {
                Ok(c) if (0..=10_000).contains(&c.0) => sum += c.0,
                _ => return crate::invalid("Each target is a percent from 0 to 100."),
            }
        }
        if sum != 10_000 {
            return crate::invalid("Stocks, bonds and cash must add up to 100.");
        }
        let json =
            serde_json::to_string(target).map_err(|e| crate::Error::Invalid(e.to_string()))?;
        self.meta_set(MIX_KEY, &json)
    }

    /// Class values rolled up into stocks, bonds and cash. Balanced funds
    /// count half and half; unclassified holdings and owner-made classes
    /// are left out, so percentages are of what is known.
    fn mix(&self, rows: &[AllocationRow]) -> Result<Vec<AllocationRow>> {
        let target = self.mix_target()?;
        let (mut stocks, mut bonds, mut cash) = (0i64, 0i64, 0i64);
        for r in rows {
            let v = r.value.0;
            match r.class_id.as_str() {
                asset_classes::US_STOCKS | asset_classes::INTL_STOCKS => stocks += v,
                asset_classes::BONDS => bonds += v,
                asset_classes::MONEY_MARKET => cash += v,
                asset_classes::BALANCED => {
                    stocks += v / 2;
                    bonds += v - v / 2;
                }
                _ => {}
            }
        }
        let known = stocks + bonds + cash;
        let groups = [
            (
                "stocks",
                "Stocks",
                stocks,
                target.as_ref().map(|t| t.stocks.clone()),
            ),
            (
                "bonds",
                "Bonds",
                bonds,
                target.as_ref().map(|t| t.bonds.clone()),
            ),
            (
                "cash",
                "Cash",
                cash,
                target.as_ref().map(|t| t.cash.clone()),
            ),
        ];
        Ok(groups
            .into_iter()
            .map(|(id, name, value, target_percent)| AllocationRow {
                class_id: id.into(),
                name: name.into(),
                value: Cents(value),
                actual_percent: percent_of(i128::from(value), i128::from(known)),
                drift: target_percent.as_deref().map(|p| {
                    let target = i128::from(known) * basis_points(p) / 10_000;
                    Cents(value - target as i64)
                }),
                target_percent,
            })
            .collect())
    }

    /// Each investment account's share in stocks, 0 to 100, for planning.
    /// Balanced and target-date funds count as half stocks; unclassified
    /// holdings are left out, as are accounts with nothing classified.
    pub fn account_stock_percent(&self) -> Result<BTreeMap<i64, f64>> {
        let report = self.allocation()?;
        Ok(report
            .by_account
            .iter()
            .filter_map(|b| {
                let mut stocks = 0.0;
                let mut known = 0.0;
                for c in &b.classes {
                    let value = c.value.0 as f64;
                    match c.class_id.as_str() {
                        "unclassified" => continue,
                        asset_classes::US_STOCKS | asset_classes::INTL_STOCKS => stocks += value,
                        asset_classes::BALANCED => stocks += value / 2.0,
                        _ => {}
                    }
                    known += value;
                }
                (known > 0.0).then(|| (b.key.parse().ok(), 100.0 * stocks / known))
            })
            .filter_map(|(id, pct)| Some((id?, pct)))
            .collect())
    }

    /// A stored setting, such as saved CSV mappings, as JSON text.
    pub fn meta_get(&self, key: &str) -> Result<Option<String>> {
        use rusqlite::OptionalExtension;
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    /// Checks whether a setting is present without loading its value.
    pub fn meta_exists(&self, key: &str) -> Result<bool> {
        Ok(self
            .conn
            .prepare("SELECT 1 FROM meta WHERE key = ?1")?
            .exists([key])?)
    }

    pub fn meta_set(&mut self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn meta_delete(&mut self, key: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM meta WHERE key = ?1", [key])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn meta_exists_checks_the_key_without_reading_its_value() {
        let dir = tempfile::tempdir().unwrap();
        let vault = crate::Vault::create(dir.path(), "test passphrase").unwrap();
        vault
            .conn
            .execute(
                "INSERT INTO meta (key, value) VALUES ('test-key', X'FF')",
                [],
            )
            .unwrap();

        assert!(vault.meta_exists("test-key").unwrap());
        assert!(!vault.meta_exists("missing-key").unwrap());
    }

    #[test]
    fn percentages_round_to_basis_points() {
        assert_eq!(super::percent_of(1, 3), "33.33");
        assert_eq!(super::percent_of(2, 3), "66.67");
        assert_eq!(super::percent_of(0, 0), "0.00");
        assert_eq!(super::security_id("BRK/B"), "BRK-B");
    }
}
