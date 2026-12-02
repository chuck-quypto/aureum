//! Previews changes to a cash reserve and compares current holdings with allocation targets.

use super::plan_for_paycheck;
use crate::{
    Cents, MoneyOutput, allocation, asset_classes,
    retirement::{self, Bucket, Plan, Result},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const AMOUNT_ERROR: &str = "The portfolio amounts are too large to preview.";

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct RebalanceRefillRequest {
    pub target_cash_months: u32,
    pub drift_threshold_bps: i32,
    pub prefer_tax_sheltered_rebalance: bool,
}

impl Default for RebalanceRefillRequest {
    fn default() -> Self {
        Self {
            target_cash_months: 12,
            drift_threshold_bps: 500,
            prefer_tax_sheltered_rebalance: true,
        }
    }
}

impl RebalanceRefillRequest {
    pub fn validate(self) -> Result<()> {
        if self.target_cash_months > 60 {
            return Err("Choose a cash target from 0 to 60 months.".into());
        }
        if !(50..=2000).contains(&self.drift_threshold_bps) {
            return Err("Choose a drift band from 0.50% to 20.00%.".into());
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct RebalanceSnapshot {
    /// Active accounts, with their vault tax bucket and latest reported balance.
    pub accounts: BTreeMap<i64, (Bucket, Option<Cents>)>,
    pub policy: allocation::Policy,
    pub holdings: Vec<allocation::ValuedHolding>,
    pub as_of: String,
    pub incomplete_holdings: bool,
}

#[derive(Debug, Serialize)]
pub struct RebalanceRefillReport {
    pub current_cash: Cents,
    pub current_cash_months: Option<f64>,
    pub target_cash: Cents,
    pub cash_gap: Cents,
    pub cash_refill_steps: Vec<CashRefillStep>,
    pub allocation_drifts: Vec<AllocationDriftRow>,
    pub has_allocation_policy: bool,
    pub max_abs_drift_bps: i32,
    pub rebalance_needed: bool,
    pub summary_note: String,
}

#[derive(Debug, Serialize)]
pub struct CashRefillStep {
    pub source_bucket: String,
    pub amount: Cents,
    pub tax_note: String,
    pub rationale: String,
}

#[derive(Debug, Serialize)]
pub struct AllocationDriftRow {
    pub asset_class: String,
    pub current_value: Cents,
    pub target_value: Cents,
    pub current_bps: i32,
    pub target_bps: i32,
    pub drift_bps: i32,
    pub action: String,
    /// Positive for adds, negative for trims.
    pub suggested_trade: Cents,
    pub exceeds_band: bool,
    pub preferred_trade_bucket: Option<String>,
}

pub fn rebalance_refill(
    plan: &Plan,
    snapshot: &RebalanceSnapshot,
    upcoming_year: i32,
    request: RebalanceRefillRequest,
) -> Result<RebalanceRefillReport> {
    request.validate()?;
    let scenario = plan_for_paycheck(plan, upcoming_year, 0)?;
    let plan_ids: BTreeSet<_> = plan
        .accounts
        .iter()
        .map(|account| account.account_id)
        .collect();
    let mut holdings_totals = BTreeMap::<i64, (Cents, Cents)>::new();
    for holding in &snapshot.holdings {
        let id = holding.account_id;
        if let Some(&(bucket, balance)) = snapshot.accounts.get(&id)
            && plan_ids.contains(&id)
            && bucket != Bucket::Cash
        {
            let (total, liquid) = holdings_totals.entry(id).or_default();
            if balance.is_none() {
                *total = total.checked_add(holding.value).ok_or(AMOUNT_ERROR)?;
            }
            if bucket == Bucket::Taxable {
                let name = holding.name.as_deref();
                if asset_classes::guess(&holding.symbol, name)
                    .is_some_and(|(class, _)| class == asset_classes::MONEY_MARKET)
                    && !asset_classes::is_exchange_traded_fund(&holding.symbol, name)
                {
                    *liquid = liquid.checked_add(holding.value).ok_or(AMOUNT_ERROR)?;
                }
            }
        }
    }
    let mut balances = BTreeMap::new();
    let mut available = BTreeMap::<Bucket, Cents>::new();
    let mut taxable_liquidity = Cents::ZERO;
    for (&id, &(bucket, balance)) in &snapshot.accounts {
        if !plan_ids.contains(&id) {
            continue;
        }
        let (holdings, liquid) = holdings_totals.get(&id).copied().unwrap_or_default();
        let balance = balance.unwrap_or(holdings);
        balances.insert(id, balance);
        let usable = if bucket == Bucket::Cash {
            balance
        } else {
            balance.max(Cents::ZERO)
        };
        let total = available.entry(bucket).or_default();
        *total = total.checked_add(usable).ok_or(AMOUNT_ERROR)?;
        taxable_liquidity = taxable_liquidity
            .checked_add(liquid.max(Cents::ZERO).min(usable.max(Cents::ZERO)))
            .ok_or(AMOUNT_ERROR)?;
    }

    let projection = retirement::paycheck_projection(&scenario, &balances, 0.0)?;
    let year = &projection.years[0];
    let current_cash = available.get(&Bucket::Cash).copied().unwrap_or_default();
    let annual_spending = year.spending.0;
    let current_cash_months =
        (annual_spending > 0).then(|| 12.0 * current_cash.0.max(0) as f64 / annual_spending as f64);
    let target_cash = Cents(
        i64::try_from(
            (i128::from(annual_spending) * i128::from(request.target_cash_months) + 6) / 12,
        )
        .map_err(|_| AMOUNT_ERROR)?,
    );
    let cash_gap = target_cash.checked_sub(current_cash).ok_or(AMOUNT_ERROR)?;
    let has_allocation_policy = !snapshot.policy.targets.is_empty();
    let allocation_drifts = if has_allocation_policy {
        allocation_drifts(snapshot, request)?
    } else {
        Vec::new()
    };
    let max_abs_drift_bps = allocation_drifts
        .iter()
        .map(|row| row.drift_bps.abs())
        .max()
        .unwrap_or_default();
    let rebalance_needed = max_abs_drift_bps > request.drift_threshold_bps;
    let mut cash_refill_steps = Vec::new();
    let mut remaining = cash_gap.max(Cents::ZERO);
    if remaining > Cents::ZERO {
        let rmds = year
            .paycheck
            .iter()
            .flat_map(|detail| &detail.draws)
            .filter(|draw| {
                snapshot
                    .accounts
                    .get(&draw.account_id)
                    .is_some_and(|(bucket, _)| *bucket == Bucket::Traditional)
            })
            .try_fold(Cents::ZERO, |total, draw| {
                let balance = balances.get(&draw.account_id).copied().unwrap_or_default();
                total.checked_add(draw.rmd.min(balance.max(Cents::ZERO)))
            })
            .ok_or(AMOUNT_ERROR)?;
        let traditional = available.entry(Bucket::Traditional).or_default();
        let used = refill_step(
            &mut cash_refill_steps,
            &mut remaining,
            "Modeled RMDs",
            rmds.min(*traditional),
            "Required distributions generally count as ordinary income.",
            format!(
                "Use the portion of the projected {} required distributions still due and available for the reserve.",
                year.year
            ),
        )?;
        *traditional = traditional.checked_sub(used).ok_or(AMOUNT_ERROR)?;
        let taxable = available.entry(Bucket::Taxable).or_default();
        let used = refill_step(
            &mut cash_refill_steps,
            &mut remaining,
            "Taxable brokerage liquidity",
            taxable_liquidity,
            "Check the tax treatment of any fund redemption or distributions.",
            "Use brokerage cash or money-market funds before selling other investments.".into(),
        )?;
        *taxable = taxable.checked_sub(used).ok_or(AMOUNT_ERROR)?;
        for bucket in Bucket::DEFAULT_ORDER.into_iter().skip(1) {
            let (tax_note, rationale) = match bucket {
                Bucket::Taxable => (
                    "Check lots for long-term gains. Realized gains can raise Medicare MAGI.",
                    if rebalance_needed {
                        "Start with above-band taxable positions when available."
                    } else {
                        "Use taxable proceeds before taking additional retirement distributions."
                    },
                ),
                Bucket::Traditional => (
                    "The taxable portion is ordinary income and can raise Medicare IRMAA.",
                    "Take additional tax-deferred distributions after using taxable assets.",
                ),
                Bucket::Hsa => (
                    "Qualified medical expenses can be reimbursed tax-free. Other distributions can incur tax or penalties.",
                    "Use these funds for eligible expenses after the earlier sources.",
                ),
                Bucket::Roth => (
                    "Qualified Roth distributions are tax-free.",
                    "Use this source last to preserve tax-free growth.",
                ),
                Bucket::Cash => continue,
            };
            refill_step(
                &mut cash_refill_steps,
                &mut remaining,
                bucket_label(bucket),
                available.get(&bucket).copied().unwrap_or_default(),
                tax_note,
                rationale.into(),
            )?;
        }
    }

    let cash_note = if cash_gap > Cents::ZERO {
        "Refill amounts are gross proceeds before any tax or withholding."
    } else {
        "Current cash covers the runway target."
    };
    let allocation_note = if !has_allocation_policy {
        "Set allocation targets in Investments to see asset-class drift."
    } else if allocation_drifts.is_empty() {
        "Add investment holdings with a positive portfolio value to compare with your targets."
    } else if rebalance_needed {
        "Some asset classes are outside the selected drift band."
    } else {
        "All measured asset classes are within the selected drift band."
    };
    let mut summary_note = if remaining > Cents::ZERO {
        format!(
            "{cash_note} Available sources leave {remaining} USD of the cash gap unfunded. {allocation_note}"
        )
    } else {
        format!("{cash_note} {allocation_note}")
    };
    if has_allocation_policy && snapshot.incomplete_holdings {
        summary_note.push_str(
            " Some investment positions or cash may be missing. Review holdings before trading.",
        );
    }
    Ok(RebalanceRefillReport {
        current_cash,
        current_cash_months,
        target_cash,
        cash_gap,
        cash_refill_steps,
        allocation_drifts,
        has_allocation_policy,
        max_abs_drift_bps,
        rebalance_needed,
        summary_note,
    })
}

fn amount(value: &MoneyOutput) -> Result<Cents> {
    value
        .cents
        .parse()
        .map(Cents)
        .map_err(|_| AMOUNT_ERROR.into())
}

fn basis_points(percent: &str) -> Result<i32> {
    Cents::parse(percent)
        .ok()
        .and_then(|value| i32::try_from(value.0).ok())
        .ok_or_else(|| AMOUNT_ERROR.into())
}

fn allocation_drifts(
    snapshot: &RebalanceSnapshot,
    request: RebalanceRefillRequest,
) -> Result<Vec<AllocationDriftRow>> {
    let report = allocation::calculate(
        allocation::AllocationInput::Valued(&snapshot.holdings),
        Vec::new(),
        Some(snapshot.policy.clone()),
        snapshot.as_of.clone(),
    )
    .map_err(|code| format!("The allocation could not be compared with its targets ({code})."))?;
    if amount(&report.known_total)? <= Cents::ZERO {
        return Ok(Vec::new());
    }
    let mut trade_order = [
        Bucket::Taxable,
        Bucket::Traditional,
        Bucket::Roth,
        Bucket::Hsa,
    ];
    if request.prefer_tax_sheltered_rebalance {
        trade_order.rotate_left(1);
    }
    let mut drifts = Vec::new();
    for row in report.rows {
        let (Some(current), Some(target), Some(target_value)) =
            (row.actual_percent, row.target_percent, row.target_value)
        else {
            continue;
        };
        let current_value = amount(&row.known_value)?;
        let target_value = amount(&target_value)?;
        let current_bps = basis_points(&current)?;
        let target_bps = basis_points(&target)?;
        if current_value == Cents::ZERO && target_bps == 0 {
            continue;
        }
        let drift_bps = current_bps.checked_sub(target_bps).ok_or(AMOUNT_ERROR)?;
        let exceeds_band =
            drift_bps.checked_abs().ok_or(AMOUNT_ERROR)? > request.drift_threshold_bps;
        let trade = target_value
            .checked_sub(current_value)
            .ok_or(AMOUNT_ERROR)?;
        let action = if !exceeds_band || row.class_id == "unclassified" || trade == Cents::ZERO {
            "hold"
        } else if trade.is_negative() {
            "trim"
        } else {
            "add"
        };
        let mut preferred_trade_bucket = None;
        if action == "trim" {
            let buckets = row
                .component_indices
                .iter()
                .filter_map(|&index| {
                    let component = &report.components[index];
                    if amount(component.value.as_ref()?).ok()? <= Cents::ZERO {
                        return None;
                    }
                    let id = component.account_id.parse::<i64>().ok()?;
                    snapshot.accounts.get(&id).map(|(bucket, _)| *bucket)
                })
                .collect::<BTreeSet<_>>();
            preferred_trade_bucket = trade_order
                .into_iter()
                .find(|bucket| buckets.contains(bucket))
                .map(|bucket| bucket_label(bucket).into());
        }
        drifts.push(AllocationDriftRow {
            asset_class: row.name,
            current_value,
            target_value,
            current_bps,
            target_bps,
            drift_bps,
            action: action.into(),
            suggested_trade: if action == "hold" { Cents::ZERO } else { trade },
            exceeds_band,
            preferred_trade_bucket,
        });
    }
    Ok(drifts)
}

fn bucket_label(bucket: Bucket) -> &'static str {
    match bucket {
        Bucket::Cash => "Cash",
        Bucket::Taxable => "Taxable",
        Bucket::Traditional => "Traditional",
        Bucket::Hsa => "HSA",
        Bucket::Roth => "Roth",
    }
}

fn refill_step(
    steps: &mut Vec<CashRefillStep>,
    remaining: &mut Cents,
    source_bucket: &'static str,
    available: Cents,
    tax_note: &'static str,
    rationale: String,
) -> Result<Cents> {
    let amount = available.min(*remaining);
    if amount > Cents::ZERO {
        *remaining = remaining.checked_sub(amount).ok_or(AMOUNT_ERROR)?;
        steps.push(CashRefillStep {
            source_bucket: source_bucket.into(),
            amount,
            tax_note: tax_note.into(),
            rationale,
        });
    }
    Ok(amount.max(Cents::ZERO))
}
