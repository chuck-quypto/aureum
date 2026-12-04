//! A position-level tax-loss and wash-sale preview.

use crate::{Cents, federal_tax, harvesting::WashSaleWindow, reports::ordinal, retirement::Result};
use serde::{Deserialize, Serialize};
use std::{cmp::Reverse, collections::HashMap};

const AMOUNT_ERROR: &str = "The taxable losses are too large to preview.";

/// Aureum sees only the activity imported for linked accounts, so it cannot
/// establish that a loss is free of a wash sale.
pub const COVERAGE_NOTE: &str = "Coverage is incomplete. Aureum checks only activity imported for linked accounts, so it can't confirm that no household account, such as a spouse's IRA or an account that isn't linked, bought the same or a substantially identical security within 30 days before a sale, or that none will within 30 days after it. Amounts here are losses without a recorded matching acquisition, not confirmed eligible losses, and the tax savings apply only if no wash sale occurs.";

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct HarvestPlannerRequest {
    pub min_loss_threshold: Cents,
    pub marginal_tax_rate_bps: i32,
    pub annual_ordinary_offset_cap: Cents,
}

impl Default for HarvestPlannerRequest {
    fn default() -> Self {
        Self {
            min_loss_threshold: Cents(50_000),
            marginal_tax_rate_bps: 2400,
            annual_ordinary_offset_cap: Cents(300_000),
        }
    }
}

impl HarvestPlannerRequest {
    pub fn validate(self) -> Result<()> {
        if !(0..=100_000_000).contains(&self.min_loss_threshold.0) {
            return Err("Choose a minimum loss from $0 to $1,000,000.".into());
        }
        if !(0..=6000).contains(&self.marginal_tax_rate_bps) {
            return Err("Choose a marginal tax rate from 0% to 60%.".into());
        }
        let statutory_limit = federal_tax::rules()?.capital_loss_limit * 100;
        if !(0..=statutory_limit).contains(&i128::from(self.annual_ordinary_offset_cap.0)) {
            return Err("Choose an ordinary-income offset cap from $0 to $3,000.".into());
        }
        Ok(())
    }

    fn savings(self, offset: Cents) -> Cents {
        // The validated offset cap and rate keep the product within i64.
        Cents((offset.0 * i64::from(self.marginal_tax_rate_bps) + 5_000) / 10_000)
    }
}

pub struct HarvestSnapshot {
    pub as_of: String,
    pub holdings: Vec<HarvestHolding>,
    pub acquisitions: Vec<HarvestAcquisition>,
}

pub struct HarvestHolding {
    pub account_name: String,
    pub symbol: String,
    pub cost_basis: Option<Cents>,
    pub market_value: Cents,
}

pub struct HarvestAcquisition {
    pub account_name: String,
    pub symbol: String,
    pub as_of: String,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct HarvestPlannerReport {
    pub as_of_date: String,
    pub taxable_holdings_scanned: usize,
    pub candidates_found: usize,
    pub total_harvestable_loss: Cents,
    /// Losses with no matching acquisition in recorded activity. Not a
    /// confirmed eligible amount: household coverage is never verified.
    pub unmatched_harvestable_loss: Cents,
    pub wash_sale_blocked_loss: Cents,
    pub estimated_tax_savings: Cents,
    pub ordinary_offset_used: Cents,
    pub carryforward_loss: Cents,
    pub candidates: Vec<HarvestCandidateRow>,
    /// Why the unmatched amounts are not confirmed as eligible losses.
    pub coverage_note: String,
    pub summary_note: String,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct HarvestCandidateRow {
    pub account_name: String,
    pub symbol: String,
    pub cost_basis: Cents,
    pub market_value: Cents,
    pub unrealized_loss: Cents,
    pub wash_sale_risk: bool,
    pub wash_sale_note: String,
    pub safe_after_date: Option<String>,
    pub estimated_tax_savings: Cents,
}

pub fn harvest_planner(
    snapshot: &HarvestSnapshot,
    request: HarvestPlannerRequest,
) -> Result<HarvestPlannerReport> {
    request.validate()?;
    let as_of = ordinal(&snapshot.as_of).map_err(|_| "Use a valid YYYY-MM-DD preview date.")?;
    let window = WashSaleWindow::new(as_of);
    let mut latest = HashMap::<String, (&HarvestAcquisition, i32)>::new();
    for acquisition in &snapshot.acquisitions {
        let day = ordinal(&acquisition.as_of).map_err(|_| "An acquisition has an invalid date.")?;
        if day > as_of || !window.contains(day) {
            continue;
        }
        let key = acquisition.symbol.trim().to_ascii_uppercase();
        let entry = latest.entry(key).or_insert((acquisition, day));
        if (day, &acquisition.account_name) > (entry.1, &entry.0.account_name) {
            *entry = (acquisition, day);
        }
    }

    let mut missing_basis = 0;
    let mut candidates = Vec::new();
    for holding in &snapshot.holdings {
        let Some(cost_basis) = holding.cost_basis.filter(|basis| !basis.is_negative()) else {
            missing_basis += 1;
            continue;
        };
        let loss = cost_basis
            .checked_sub(holding.market_value)
            .ok_or(AMOUNT_ERROR)?;
        if loss <= Cents::ZERO || loss < request.min_loss_threshold {
            continue;
        }
        let blocking = latest.get(&holding.symbol.trim().to_ascii_uppercase());
        let (wash_sale_note, safe_after_date) = match blocking {
            Some((acquisition, day)) => (
                format!(
                    "Matching purchase or reinvestment in {} on {}, within 30 days.",
                    acquisition.account_name, acquisition.as_of
                ),
                Some(WashSaleWindow::new(*day).first_day_after()?),
            ),
            None => ("No matching acquisition in recorded activity.".into(), None),
        };
        candidates.push(HarvestCandidateRow {
            account_name: holding.account_name.clone(),
            symbol: holding.symbol.clone(),
            market_value: holding.market_value,
            cost_basis,
            unrealized_loss: loss,
            wash_sale_risk: blocking.is_some(),
            wash_sale_note,
            safe_after_date,
            estimated_tax_savings: Cents::ZERO,
        });
    }
    candidates.sort_by(|a, b| {
        (Reverse(a.unrealized_loss), &a.account_name, &a.symbol).cmp(&(
            Reverse(b.unrealized_loss),
            &b.account_name,
            &b.symbol,
        ))
    });

    let mut safe = Cents::ZERO;
    let mut blocked = Cents::ZERO;
    for row in &mut candidates {
        if row.wash_sale_risk {
            blocked = blocked
                .checked_add(row.unrealized_loss)
                .ok_or(AMOUNT_ERROR)?;
        } else {
            let previous_savings = request.savings(safe.min(request.annual_ordinary_offset_cap));
            safe = safe.checked_add(row.unrealized_loss).ok_or(AMOUNT_ERROR)?;
            row.estimated_tax_savings = request
                .savings(safe.min(request.annual_ordinary_offset_cap))
                .checked_sub(previous_savings)
                .ok_or(AMOUNT_ERROR)?;
        }
    }
    let ordinary_offset_used = safe.min(request.annual_ordinary_offset_cap);
    let mut summary_note = if candidates.is_empty() {
        "No taxable holdings with known cost basis met the minimum loss.".to_owned()
    } else {
        "Savings use the ordinary-income offset and assume no capital gains to offset. The wash-sale check covers matching symbols in recorded buys and reinvestments. Review other substantially identical securities and any purchases or reinvestments planned within 30 days after a sale.".to_owned()
    };
    if !candidates.is_empty() && latest.is_empty() {
        summary_note
            .push_str(" No recent purchases or reinvestments were found in the recorded activity.");
    }
    if missing_basis > 0 {
        summary_note.push_str(&format!(
            " Skipped {missing_basis} with unavailable cost basis."
        ));
    }
    Ok(HarvestPlannerReport {
        as_of_date: snapshot.as_of.clone(),
        taxable_holdings_scanned: snapshot.holdings.len(),
        candidates_found: candidates.len(),
        total_harvestable_loss: safe.checked_add(blocked).ok_or(AMOUNT_ERROR)?,
        unmatched_harvestable_loss: safe,
        wash_sale_blocked_loss: blocked,
        estimated_tax_savings: request.savings(ordinary_offset_used),
        ordinary_offset_used,
        carryforward_loss: safe.checked_sub(ordinary_offset_used).ok_or(AMOUNT_ERROR)?,
        candidates,
        coverage_note: COVERAGE_NOTE.into(),
        summary_note,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_taxable_losses_and_caps_the_ordinary_income_offset() {
        let holding = |symbol: &str, cost_basis: Option<i64>| HarvestHolding {
            account_name: "Sample brokerage".into(),
            symbol: symbol.into(),
            market_value: Cents(500_000),
            cost_basis: cost_basis.map(Cents),
        };
        let snapshot = HarvestSnapshot {
            as_of: "2026-11-30".into(),
            holdings: vec![
                holding("SYNLOSS", Some(925_000)),
                holding("SYNNOBASE", None),
                holding("SYNGAIN", Some(425_000)),
                holding("SYNSMALL", Some(525_000)),
                holding("SYNATMIN", Some(550_000)),
            ],
            acquisitions: vec![],
        };

        let report = harvest_planner(&snapshot, HarvestPlannerRequest::default()).unwrap();
        assert_eq!(report.as_of_date, snapshot.as_of);
        assert_eq!(report.taxable_holdings_scanned, 5);
        assert_eq!(report.candidates_found, 2);
        assert_eq!(report.candidates[0].symbol, "SYNLOSS");
        assert_eq!(report.candidates[0].unrealized_loss, Cents(425_000));
        assert_eq!(report.candidates[1].symbol, "SYNATMIN");
        assert_eq!(report.total_harvestable_loss, Cents(475_000));
        assert_eq!(report.unmatched_harvestable_loss, Cents(475_000));
        assert_eq!(report.ordinary_offset_used, Cents(300_000));
        assert_eq!(report.estimated_tax_savings, Cents(72_000));
        assert_eq!(report.carryforward_loss, Cents(175_000));
        assert_eq!(report.candidates[0].estimated_tax_savings, Cents(72_000));
        assert_eq!(report.candidates[1].estimated_tax_savings, Cents::ZERO);
        assert!(report.summary_note.contains("basis"));
    }

    #[test]
    fn blocks_matching_acquisitions_through_day_30_across_accounts() {
        let holding = |account: &str, symbol: &str| HarvestHolding {
            account_name: account.into(),
            symbol: symbol.into(),
            market_value: Cents(500_000),
            cost_basis: Some(Cents(600_000)),
        };
        let acquisition = |account: &str, symbol: &str, date: &str| HarvestAcquisition {
            account_name: account.into(),
            symbol: symbol.into(),
            as_of: date.into(),
        };
        let snapshot = HarvestSnapshot {
            as_of: "2028-03-01".into(),
            holdings: vec![
                holding("Sample taxable B", "SYNEDGE"),
                holding("Sample taxable A", "SYNLAST"),
                holding("Sample taxable A", "SYNOLD"),
                holding("Sample taxable A", "SYNDAY"),
            ],
            acquisitions: vec![
                acquisition("Sample Roth IRA", "synlast", "2028-02-29"),
                acquisition("Sample HSA", "SYNLAST", "2028-02-27"),
                acquisition("Sample traditional IRA", "SYNEDGE", "2028-01-31"),
                acquisition("Sample Roth IRA", "SYNOLD", "2028-01-30"),
                acquisition("Sample taxable A", "SYNDAY", "2028-03-01"),
            ],
        };
        let report = harvest_planner(&snapshot, HarvestPlannerRequest::default()).unwrap();

        let rows = &report.candidates;
        assert_eq!(
            rows.iter().map(|r| r.symbol.as_str()).collect::<Vec<_>>(),
            ["SYNDAY", "SYNLAST", "SYNOLD", "SYNEDGE"]
        );
        assert_eq!(rows[0].safe_after_date.as_deref(), Some("2028-04-01"));
        assert_eq!(rows[1].safe_after_date.as_deref(), Some("2028-03-31"));
        assert!(
            rows[1]
                .wash_sale_note
                .contains("Sample Roth IRA on 2028-02-29")
        );
        assert!(!rows[2].wash_sale_risk);
        assert_eq!(rows[2].safe_after_date, None);
        assert_eq!(rows[3].safe_after_date.as_deref(), Some("2028-03-02"));
        assert_eq!(rows[1].estimated_tax_savings, Cents::ZERO);
        assert_eq!(report.wash_sale_blocked_loss, Cents(300_000));
        assert_eq!(report.unmatched_harvestable_loss, Cents(100_000));
        assert_eq!(report.estimated_tax_savings, Cents(24_000));
        assert_eq!(report.carryforward_loss, Cents::ZERO);
    }

    #[test]
    fn reports_unavailable_basis_without_inventing_a_loss() {
        let report = harvest_planner(
            &HarvestSnapshot {
                as_of: "2026-11-30".into(),
                holdings: vec![HarvestHolding {
                    account_name: "Sample taxable".into(),
                    symbol: "SYNUNKNOWN".into(),
                    market_value: Cents(900_000),
                    cost_basis: None,
                }],
                acquisitions: vec![],
            },
            HarvestPlannerRequest::default(),
        )
        .unwrap();
        assert_eq!(report.taxable_holdings_scanned, 1);
        assert_eq!(report.candidates_found, 0);
        assert_eq!(report.total_harvestable_loss, Cents::ZERO);
        assert!(report.summary_note.contains("No taxable holdings"));
        assert!(report.summary_note.contains("unavailable cost basis"));
    }

    #[test]
    fn enforces_request_bounds_and_rejects_unrecognized_fields() {
        assert_eq!(
            serde_json::from_str::<HarvestPlannerRequest>("{}").unwrap(),
            HarvestPlannerRequest::default()
        );
        for valid in [
            r#"{"min_loss_threshold":"0","marginal_tax_rate_bps":0,"annual_ordinary_offset_cap":"0"}"#,
            r#"{"min_loss_threshold":"1000000","marginal_tax_rate_bps":6000,"annual_ordinary_offset_cap":"3000"}"#,
        ] {
            serde_json::from_str::<HarvestPlannerRequest>(valid)
                .unwrap()
                .validate()
                .unwrap();
        }
        for invalid in [
            r#"{"min_loss_threshold":"-0.01"}"#,
            r#"{"min_loss_threshold":"1000000.01"}"#,
            r#"{"marginal_tax_rate_bps":-1}"#,
            r#"{"marginal_tax_rate_bps":6001}"#,
            r#"{"annual_ordinary_offset_cap":"-0.01"}"#,
            r#"{"annual_ordinary_offset_cap":"3000.01"}"#,
        ] {
            assert!(
                serde_json::from_str::<HarvestPlannerRequest>(invalid)
                    .unwrap()
                    .validate()
                    .is_err()
            );
        }
        for malformed in [
            r#"{"min_loss_threshold":500}"#,
            r#"{"marginal_tax_rate_bps":24.5}"#,
            r#"{"annual_ordinary_offset_cap":"0.001"}"#,
            r#"{"unknown":true}"#,
        ] {
            assert!(serde_json::from_str::<HarvestPlannerRequest>(malformed).is_err());
        }
    }

    #[test]
    fn returns_an_error_if_candidate_totals_overflow() {
        let holding = |symbol: &str| HarvestHolding {
            account_name: "Sample taxable".into(),
            symbol: symbol.into(),
            market_value: Cents::ZERO,
            cost_basis: Some(Cents(i64::MAX)),
        };
        let snapshot = HarvestSnapshot {
            as_of: "2026-11-30".into(),
            holdings: vec![holding("SYNA"), holding("SYNB")],
            acquisitions: vec![],
        };
        assert_eq!(
            harvest_planner(&snapshot, HarvestPlannerRequest::default()).unwrap_err(),
            AMOUNT_ERROR
        );
    }
}
