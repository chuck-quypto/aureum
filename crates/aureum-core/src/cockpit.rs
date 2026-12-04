//! The upcoming retirement paycheck and its spending, tax and Medicare guardrails.

use crate::{
    Cents,
    retirement::{
        self, AccountDraw, Bucket, Conversion, IRMAA_LOOKBACK_YEARS, IncomeKind, PaycheckDetails,
        Plan, Projection, Result, ShockYear, Tables, YearRow,
    },
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

mod calendar;
mod checkin;
mod drawdown;
mod giving;
mod harvest;
mod legacy;
mod rebalance;
mod rmd_schedule;
mod snapshot_diff;
mod survivor;
pub use calendar::{
    CalendarMonthRow, CashFlowCalendarReport, CashFlowCalendarRequest, cash_flow_calendar,
};
pub use checkin::{CheckInPacket, CheckInRequest, CheckInSnapshots, checkin_packet};
pub use drawdown::{
    DrawdownOptionSummary, DrawdownStrategyReport, DrawdownStrategyRequest, drawdown_strategy,
};
pub use giving::{
    CapGainHarvestPreview, GivingCapGainsReport, GivingCapGainsRequest, GivingStrategySummary,
    giving_capgains,
};
pub use harvest::{
    HarvestAcquisition, HarvestCandidateRow, HarvestHolding, HarvestPlannerReport,
    HarvestPlannerRequest, HarvestSnapshot, harvest_planner,
};
pub use legacy::{
    LegacyBucketRow, LegacyConversionComparison, LegacyHeirReport, LegacyHeirRequest, legacy_heir,
};
pub use rebalance::{
    AllocationDriftRow, CashRefillStep, RebalanceRefillReport, RebalanceRefillRequest,
    RebalanceSnapshot, rebalance_refill,
};
pub use retirement::{HealthcareRequest, RothLadderRequest, RothLadderStrategy};
pub use rmd_schedule::{RmdScheduleReport, RmdScheduleRequest, RmdScheduleYearRow, rmd_schedule};
pub use snapshot_diff::{
    CheckInSnapshot, CheckInSnapshotDiff, GuardrailTransition, SnapshotGuardrail, checkin_snapshot,
    checkin_snapshot_diff,
};
pub use survivor::{
    SurvivorConversionMitigation, SurvivorPenaltyReport, SurvivorPenaltyRequest, survivor_penalty,
};

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct WhatIf {
    pub spending_delta_percent: f64,
    pub retirement_year_shift: i32,
    pub first_year_market_shock_percent: f64,
    pub extra_roth_conversion_cents: i64,
}

impl WhatIf {
    fn validate(self) -> Result<()> {
        if !(-25.0..=25.0).contains(&self.spending_delta_percent) {
            return Err("The spending adjustment must be between -25% and +25%.".into());
        }
        if !(-3..=5).contains(&self.retirement_year_shift) {
            return Err("The retirement year shift must be between -3 and +5 years.".into());
        }
        if !(-40.0..=0.0).contains(&self.first_year_market_shock_percent) {
            return Err("The market shock must be between -40% and 0%.".into());
        }
        if !(0..=10_000_000).contains(&self.extra_roth_conversion_cents) {
            return Err("The extra Roth conversion must be between $0 and $100,000.".into());
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct Cockpit {
    pub paycheck: Paycheck,
    pub tax_window: TaxWindow,
    pub guardrails: Vec<Guardrail>,
    pub horizon: Horizon,
    pub effective_tax_rate_percent: Option<f64>,
    pub withdrawal_rate_percent: Option<f64>,
    pub what_if_active: bool,
    pub conversion_requested: Cents,
    pub conversion_projected: Cents,
}

#[derive(Debug, Serialize)]
pub struct Paycheck {
    pub year: i32,
    pub upcoming_year: i32,
    pub lines: Vec<PaycheckLine>,
    pub accounts: Vec<AccountDraw>,
}

#[derive(Debug, Serialize)]
pub struct PaycheckLine {
    pub id: &'static str,
    pub label: &'static str,
    pub group: PaycheckGroup,
    pub annual: Cents,
    pub monthly: Cents,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PaycheckGroup {
    Income,
    Withdrawal,
    Cost,
    Total,
}

#[derive(Debug, Serialize)]
pub struct TaxWindow {
    pub joint: bool,
    pub bracket_percent: i64,
    pub ordinary_taxable: Cents,
    pub bracket_floor: Cents,
    pub bracket_ceiling: Option<Cents>,
    pub bracket_room: Option<Cents>,
    pub magi: Cents,
    pub premium_year: i32,
    pub irmaa_table_year: i32,
    pub irmaa_applies: bool,
    pub irmaa_tier: usize,
    pub irmaa_floor: Cents,
    /// The first cent of MAGI that reaches the next tier.
    pub next_irmaa_cliff: Option<Cents>,
    pub irmaa_distance: Option<Cents>,
    pub roth_conversion_headroom: Cents,
}

#[derive(Debug, Serialize)]
pub struct RothLadderReport {
    pub request: RothLadderRequest,
    pub bracket_rates: Vec<i64>,
    pub total_converted: Cents,
    pub uses_projected_roth_account: bool,
    pub baseline: RothLadderTotals,
    pub ladder: RothLadderTotals,
    /// All deltas are ladder minus baseline.
    pub lifetime_tax_delta: Cents,
    pub lifetime_irmaa_delta: Cents,
    pub cumulative_rmd_delta: Cents,
    pub peak_rmd_delta: Cents,
    pub ending_net_worth_delta: Cents,
    pub years: Vec<RothLadderYear>,
}

#[derive(Debug, Serialize)]
pub struct RothLadderTotals {
    pub lifetime_tax: Cents,
    pub lifetime_irmaa: Cents,
    pub cumulative_rmd: Cents,
    pub peak_rmd: Cents,
    pub ending_net_worth: Cents,
    pub ending_roth_share_percent: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct RothLadderYear {
    pub year: i32,
    pub ages: Vec<i32>,
    pub joint: bool,
    pub planned_conversion: Cents,
    pub irmaa_premium_year: Option<i32>,
    pub baseline: RothHeadroom,
    pub ladder: RothHeadroom,
    pub tax_delta: Cents,
    pub rmd_before: Cents,
    pub rmd_after: Cents,
}

#[derive(Debug, Serialize)]
pub struct RothHeadroom {
    pub marginal_federal_rate: i64,
    pub federal_headroom: Option<Cents>,
    pub irmaa_headroom: Option<Cents>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimingRequest {
    pub primary_claim_age: u32,
    pub spouse_claim_age: Option<u32>,
}

#[derive(Debug, Serialize)]
pub struct HealthcareReport {
    pub total_pre65_bridge_cost: Cents,
    pub lifetime_healthcare_and_irmaa: Cents,
    pub lifetime_healthcare_delta: Cents,
    pub ending_net_worth: Cents,
    pub ending_net_worth_delta: Cents,
    pub baseline_first_shortfall_year: Option<i32>,
    pub modeled_first_shortfall_year: Option<i32>,
    /// The sum of projected LTC bills in the plan's base-year dollars.
    pub recommended_ltc_reserve: Cents,
    pub years: Vec<HealthcareYear>,
}

#[derive(Debug, Serialize)]
pub struct HealthcareYear {
    pub year: i32,
    /// The primary person's age, while alive.
    pub age: Option<i32>,
    pub pre65_bridge: Cents,
    pub medicare_and_irmaa: Cents,
    pub ltc_cost: Cents,
    pub total_healthcare: Cents,
    pub ending_balance: Cents,
}

#[derive(Debug, Default, Serialize)]
pub struct SocialSecurityClaimingReport {
    pub has_social_security: bool,
    pub baseline_primary_age: Option<u32>,
    pub baseline_spouse_age: Option<u32>,
    pub uses_estimated_claim_dates: bool,
    pub baseline: Option<ClaimingStrategySummary>,
    pub strategies: Vec<ClaimingStrategySummary>,
}

#[derive(Debug, Serialize)]
pub struct ClaimingStrategySummary {
    pub id: &'static str,
    pub label: &'static str,
    pub primary_age: Option<u32>,
    pub spouse_age: Option<u32>,
    pub first_full_year_benefit: Cents,
    pub lifetime_gross_ss: Cents,
    pub lifetime_after_tax_ss: Cents,
    pub lifetime_tax_and_irmaa_delta: Cents,
    pub ending_net_worth: Cents,
    pub ending_net_worth_delta: Cents,
    pub breakeven_age_vs_62: Option<u32>,
    pub survivor_annual_ss: Option<Cents>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(tag = "preset", rename_all = "snake_case", deny_unknown_fields)]
pub enum StressScenario {
    #[serde(rename = "stagflation_1966")]
    Stagflation1966 {},
    #[serde(rename = "dotcom_2000")]
    Dotcom2000 {},
    #[serde(rename = "gfc_2008")]
    Gfc2008 {},
    Custom {
        year1_return_bps: i32,
        year2_return_bps: i32,
        inflation_spike_bps: i32,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StressRequest {
    pub scenario: StressScenario,
    pub guardrail_spending_cut_bps: Option<i32>,
}

impl StressRequest {
    fn shocks(self) -> Result<Vec<ShockYear>> {
        // Illustrative paths, in (nominal stock return, added inflation) basis points.
        let rates: &[(i32, i32)] = match self.scenario {
            StressScenario::Stagflation1966 {} => &[
                (-1200, 400),
                (-800, 600),
                (100, 600),
                (-500, 400),
                (400, 200),
            ],
            StressScenario::Dotcom2000 {} => {
                &[(-1000, 0), (-1500, 0), (-2200, 0), (1400, 0), (800, 0)]
            }
            StressScenario::Gfc2008 {} => &[(-3700, 0), (500, 0), (1000, 0), (1500, 0)],
            StressScenario::Custom {
                year1_return_bps,
                year2_return_bps,
                inflation_spike_bps,
            } => {
                if !(-6000..=3000).contains(&year1_return_bps) {
                    return Err("The year 1 stock return must be between -60% and +30%.".into());
                }
                if !(-6000..=3000).contains(&year2_return_bps) {
                    return Err("The year 2 stock return must be between -60% and +30%.".into());
                }
                if !(0..=1200).contains(&inflation_spike_bps) {
                    return Err(
                        "Added inflation must be between 0 and 12 percentage points.".into(),
                    );
                }
                &[
                    (year1_return_bps, inflation_spike_bps),
                    (year2_return_bps, inflation_spike_bps),
                ]
            }
        };
        if !(0..=2500).contains(&self.guardrail_spending_cut_bps.unwrap_or(0)) {
            return Err("The temporary spending cut must be between 0% and 25%.".into());
        }
        Ok(rates
            .iter()
            .map(|&(stocks, inflation)| ShockYear {
                stocks_percent: f64::from(stocks) / 100.0,
                added_inflation_percent: f64::from(inflation) / 100.0,
            })
            .collect())
    }
}

#[derive(Debug, Serialize)]
pub struct StressTestReport {
    pub request: StressRequest,
    pub start_year: i32,
    pub horizon_years: usize,
    pub baseline: StressSummary,
    pub stressed: StressSummary,
    pub ending_net_worth_delta: Cents,
    pub max_guardrail_cut_annual: Cents,
    pub years: Vec<StressYear>,
}

#[derive(Debug, Serialize)]
pub struct StressSummary {
    pub ending_net_worth: Cents,
    pub first_shortfall_year: Option<i32>,
    /// Consecutive years fully funded before the first shortfall.
    pub funded_years: usize,
    /// Peak-to-trough decline in the portfolio balance, including withdrawals.
    pub worst_drawdown_percent: f64,
    /// Years covered by opening cash and taxable balances, or None if no draw is needed.
    pub cash_buffer_runway_years: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct StressYear {
    pub year: i32,
    pub ages: Vec<i32>,
    pub stock_return_percent: f64,
    pub portfolio_return_percent: f64,
    pub inflation_percent: f64,
    pub guardrail_spending_cut: Cents,
    pub planned_net_spendable: Cents,
    pub stressed_net_spendable: Cents,
    pub ending_portfolio_balance: Cents,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Ok,
    Watch,
    Action,
}

#[derive(Debug, Serialize)]
pub struct Guardrail {
    pub status: Status,
    pub id: &'static str,
    pub title: &'static str,
    pub summary: String,
    pub metric: String,
}

#[derive(Debug, Serialize)]
pub struct Horizon {
    pub last_year: i32,
    pub depleted_year: Option<i32>,
    pub shortfall_year: Option<i32>,
    pub ending_balance: Cents,
    pub unshocked_ending_balance: Cents,
    pub unshocked_depleted_year: Option<i32>,
}

fn paycheck(plan: &Plan, year: &YearRow, detail: &PaycheckDetails, upcoming_year: i32) -> Paycheck {
    use PaycheckGroup::{Cost, Income, Total, Withdrawal};

    let mut lines = Vec::new();
    let mut add = |id, label, group, annual: Cents| {
        let remainder = annual.0 % 12;
        let round = if remainder.abs() >= 6 {
            remainder.signum()
        } else {
            0
        };
        lines.push(PaycheckLine {
            id,
            label,
            group,
            annual,
            monthly: Cents(annual.0 / 12 + round),
        });
    };
    let income = detail.income;
    let gross = year.gross_cash_flow();
    let net = year.net_spendable();
    add(
        "social_security",
        "Social Security",
        Income,
        year.social_security,
    );
    add("pension", "Pensions", Income, Cents(income.pension));
    add(
        "deferred_comp",
        "Deferred compensation",
        Income,
        Cents(income.deferred_comp),
    );
    add(
        "other_income",
        "Other scheduled income",
        Income,
        Cents(income.other),
    );
    add(
        "rmd",
        "Required minimum distributions",
        Withdrawal,
        year.rmd,
    );
    for bucket in plan.effective_withdrawal_order() {
        let (id, label) = match bucket {
            Bucket::Cash => ("cash", "Cash"),
            Bucket::Taxable => ("taxable", "Taxable brokerage"),
            Bucket::Traditional => ("traditional", "Traditional retirement"),
            Bucket::Roth => ("roth", "Roth"),
            Bucket::Hsa => ("hsa", "HSA"),
        };
        add(
            id,
            label,
            Withdrawal,
            year.withdrawals.get(bucket).copied().unwrap_or_default(),
        );
    }
    add("gross", "Gross inflows", Total, gross);
    add("federal_tax", "Federal income tax", Cost, -year.federal_tax);
    add("state_tax", "State income tax", Cost, -year.state_tax);
    add(
        "medicare",
        "Medicare premiums in the plan",
        Cost,
        -year.medicare,
    );
    add("irmaa", "Medicare surcharges (IRMAA)", Cost, -year.irmaa);
    add("net_spendable", "Net spendable", Total, net);
    add("target", "Spending target", Total, year.spending);
    add(
        "difference",
        "Surplus or shortfall",
        Total,
        net - year.spending,
    );
    Paycheck {
        year: year.year,
        upcoming_year,
        lines,
        accounts: detail.draws.clone(),
    }
}

fn adjust_spending(plan: &mut Plan, delta: f64) {
    if delta == 0.0 {
        return;
    }
    let factor = 1.0 + delta / 100.0;
    if let Some(budgets) = &mut plan.two_budgets {
        budgets.everyday_monthly = Cents(retirement::scale(budgets.everyday_monthly.0, factor));
        if !budgets.spend_down {
            budgets.decum_rate_percent *= factor;
        }
    } else {
        plan.monthly_spending = Cents(retirement::scale(plan.monthly_spending.0, factor));
    }
}

fn add_conversion(plan: &mut Plan, year: i32, extra: i64) -> Result<Cents> {
    let total = plan
        .roth_conversions
        .iter()
        .filter(|c| c.year == year)
        .try_fold(extra, |sum, c| {
            sum.checked_add(c.amount.0)
                .ok_or("The Roth conversion amount is too large.")
        })?;
    if extra > 0 {
        if let Some(existing) = plan.roth_conversions.iter_mut().find(|c| c.year == year) {
            existing.amount += Cents(extra);
        } else {
            plan.roth_conversions.push(Conversion {
                year,
                amount: Cents(extra),
            });
        }
    }
    Ok(Cents(total))
}

fn paycheck_year(plan: &Plan, upcoming: i32, shift: i32) -> i32 {
    (plan.first_year + shift).max(upcoming)
}

fn plan_for_paycheck(plan: &Plan, upcoming: i32, shift: i32) -> Result<Plan> {
    retirement::validate(plan)?;
    if !(1900..=2200).contains(&upcoming) {
        return Err("The paycheck year is out of range.".into());
    }
    let first = paycheck_year(plan, upcoming, shift);
    let last = plan.first_year + plan.years as i32 - 1;
    if first > last {
        return Err(format!(
            "The plan ends in {last}. Extend its years to project a {first} retirement paycheck."
        ));
    }
    let mut scenario = plan.clone();
    scenario.first_year = first;
    scenario.years = (last - first + 1) as u32;
    scenario
        .roth_conversions
        .retain(|c| c.year >= first || c.year == upcoming - 1 && c.year == plan.dollars_year);
    Ok(scenario)
}

fn plan_for_what_if(plan: &Plan, upcoming: i32, what_if: WhatIf) -> Result<Plan> {
    what_if.validate()?;
    let mut scenario = plan_for_paycheck(plan, upcoming, what_if.retirement_year_shift)?;
    adjust_spending(&mut scenario, what_if.spending_delta_percent);
    Ok(scenario)
}

/// The edits the owner can explicitly save. Conversion tax years are calendar years.
pub fn plan_with_saved_changes(plan: &Plan, upcoming: i32, overrides: WhatIf) -> Result<Plan> {
    overrides.validate()?;
    retirement::validate(plan)?;
    if !(1900..=2200).contains(&upcoming) {
        return Err("The paycheck year is out of range.".into());
    }
    if overrides.spending_delta_percent == 0.0 && overrides.extra_roth_conversion_cents == 0 {
        return Err("Choose a spending or Roth conversion adjustment to save.".into());
    }
    let mut updated = plan.clone();
    adjust_spending(&mut updated, overrides.spending_delta_percent);
    let year = paycheck_year(plan, upcoming, overrides.retirement_year_shift);
    add_conversion(&mut updated, year, overrides.extra_roth_conversion_cents)?;
    retirement::validate(&updated)?;
    Ok(updated)
}

/// Runs on an in-memory copy from the upcoming calendar year or the plan's later retirement start.
pub fn project(
    plan: &Plan,
    balances: &BTreeMap<i64, Cents>,
    upcoming: i32,
    overrides: Option<WhatIf>,
) -> Result<Cockpit> {
    let overrides = overrides.unwrap_or_default();
    let mut scenario = plan_for_what_if(plan, upcoming, overrides)?;
    let first = scenario.first_year;
    let before_extra = (overrides.extra_roth_conversion_cents > 0)
        .then(|| retirement::paycheck_projection(&scenario, balances, 0.0))
        .transpose()?;
    let conversion_requested =
        add_conversion(&mut scenario, first, overrides.extra_roth_conversion_cents)?;

    let projection = retirement::paycheck_projection(&scenario, balances, 0.0)?;
    let row = &projection.years[0];
    let detail = row
        .paycheck
        .as_ref()
        .expect("paycheck projection captures its first year");
    let paycheck = paycheck(&scenario, row, detail, upcoming);
    let horizon = horizon(
        &scenario,
        balances,
        &projection,
        overrides.first_year_market_shock_percent,
    )?;
    let tax_window = tax_window(&scenario, balances, row)?;
    let portfolio_need = Cents(
        (row.spending + row.income_tax + row.medicare + row.irmaa
            - row.social_security
            - row.other_income)
            .0
            .max(0),
    );
    let withdrawal_rate_percent = percent(portfolio_need, detail.opening_total);
    let guardrails = vec![
        spending_guardrail(&scenario, balances, row, detail, portfolio_need)?,
        cash_guardrail(detail.opening_cash, portfolio_need),
        rmd_guardrail(&scenario, balances, &projection),
        shock_guardrail(&horizon, overrides.first_year_market_shock_percent),
        roth_guardrail(
            &tax_window,
            row.conversions,
            conversion_requested,
            before_extra.as_ref().map(|p| &p.years[0]),
        ),
    ];
    Ok(Cockpit {
        paycheck,
        tax_window,
        guardrails,
        horizon,
        effective_tax_rate_percent: percent(row.income_tax, row.agi),
        withdrawal_rate_percent,
        what_if_active: overrides != WhatIf::default(),
        conversion_requested,
        conversion_projected: row.conversions,
    })
}

fn percent(amount: Cents, base: Cents) -> Option<f64> {
    (base.0 > 0).then(|| 100.0 * amount.0 as f64 / base.0 as f64)
}

const HEALTHCARE_AMOUNT_ERROR: &str = "The healthcare amounts are too large to project.";

fn healthcare_total(amounts: impl IntoIterator<Item = Cents>) -> Result<Cents> {
    amounts
        .into_iter()
        .try_fold(Cents::ZERO, Cents::checked_add)
        .ok_or_else(|| HEALTHCARE_AMOUNT_ERROR.into())
}

pub fn healthcare_preview(
    plan: &Plan,
    balances: &BTreeMap<i64, Cents>,
    upcoming: i32,
    request: HealthcareRequest,
) -> Result<HealthcareReport> {
    let plan = plan_for_paycheck(plan, upcoming, 0)?;
    let modeled = retirement::healthcare_projection(&plan, balances, request)?;
    let baseline = retirement::project(&plan, balances)?;
    let total_cost = |projection: &Projection| {
        healthcare_total(
            projection
                .years
                .iter()
                .flat_map(|row| [row.medicare, row.irmaa, row.pre65_bridge, row.ltc_cost]),
        )
    };
    let lifetime_healthcare_and_irmaa = total_cost(&modeled)?;
    let lifetime_healthcare_delta = lifetime_healthcare_and_irmaa
        .checked_sub(total_cost(&baseline)?)
        .ok_or(HEALTHCARE_AMOUNT_ERROR)?;
    let reserve = modeled
        .years
        .iter()
        .filter(|row| row.ltc_cost > Cents::ZERO)
        .try_fold(Cents::ZERO, |reserve, row| {
            let today = retirement::scale(
                row.ltc_cost.0,
                retirement::inflation_factor(&plan, row.year).recip(),
            );
            if today == i64::MAX {
                return None;
            }
            reserve.checked_add(Cents(today))
        })
        .ok_or(HEALTHCARE_AMOUNT_ERROR)?;
    let first_shortfall = |projection: &Projection| {
        projection
            .years
            .iter()
            .find(|row| row.shortfall > Cents::ZERO)
            .map(|row| row.year)
    };
    let baseline_first_shortfall_year = first_shortfall(&baseline);
    let modeled_first_shortfall_year = first_shortfall(&modeled);
    let last = modeled.years.last().expect("a valid plan has a year");
    let baseline_last = baseline.years.last().expect("a valid plan has a year");
    let primary = &plan.people[0];
    let years = modeled
        .years
        .iter()
        .enumerate()
        .filter(|&(i, row)| {
            i == 0
                || row.year == last.year
                || row.ages.contains(&65)
                || row.ltc_cost > Cents::ZERO
                || Some(row.year) == baseline_first_shortfall_year
                || Some(row.year) == modeled_first_shortfall_year
                || modeled.years[i - 1].ltc_cost > Cents::ZERO
                || modeled.years[i - 1].ages.len() != row.ages.len()
        })
        .map(|(_, row)| {
            let medicare_and_irmaa = healthcare_total([row.medicare, row.irmaa])?;
            Ok(HealthcareYear {
                year: row.year,
                age: retirement::lives(primary, row.year).then_some(row.year - primary.birth_year),
                pre65_bridge: row.pre65_bridge,
                medicare_and_irmaa,
                ltc_cost: row.ltc_cost,
                total_healthcare: healthcare_total([
                    medicare_and_irmaa,
                    row.pre65_bridge,
                    row.ltc_cost,
                ])?,
                ending_balance: row.ending_total,
            })
        })
        .collect::<Result<_>>()?;

    Ok(HealthcareReport {
        total_pre65_bridge_cost: healthcare_total(
            modeled.years.iter().map(|row| row.pre65_bridge),
        )?,
        lifetime_healthcare_and_irmaa,
        lifetime_healthcare_delta,
        ending_net_worth: last.ending_total,
        ending_net_worth_delta: last
            .ending_total
            .checked_sub(baseline_last.ending_total)
            .ok_or(HEALTHCARE_AMOUNT_ERROR)?,
        baseline_first_shortfall_year,
        modeled_first_shortfall_year,
        recommended_ltc_reserve: reserve,
        years,
    })
}

pub fn stress_test(
    plan: &Plan,
    balances: &BTreeMap<i64, Cents>,
    upcoming: i32,
    request: StressRequest,
) -> Result<StressTestReport> {
    let shocks = request.shocks()?;
    let plan = plan_for_paycheck(plan, upcoming, 0)?;
    let baseline = retirement::paycheck_projection(&plan, balances, 0.0)?;
    let detail = baseline.years[0]
        .paycheck
        .as_ref()
        .expect("paycheck projection captures its first year");
    let stressed = retirement::stress_projection(
        &plan,
        balances,
        &baseline,
        &shocks,
        request.guardrail_spending_cut_bps.unwrap_or(0),
    )?;
    let years = baseline
        .years
        .iter()
        .zip(&stressed.years)
        .take(8)
        .enumerate()
        .map(|(i, (planned, stressed))| {
            let shock = shocks.get(i);
            StressYear {
                year: stressed.year,
                ages: stressed.ages.clone(),
                stock_return_percent: shock
                    .map_or(plan.assumptions.stocks_return_percent, |s| s.stocks_percent),
                portfolio_return_percent: stressed.return_percent,
                inflation_percent: plan.assumptions.inflation_percent
                    + shock.map_or(0.0, |s| s.added_inflation_percent),
                guardrail_spending_cut: stressed.guardrail_spending_cut,
                planned_net_spendable: planned.net_spendable(),
                stressed_net_spendable: stressed.net_spendable(),
                ending_portfolio_balance: stressed.ending_total,
            }
        })
        .collect();
    let max_guardrail_cut_annual = stressed
        .years
        .iter()
        .map(|y| y.guardrail_spending_cut)
        .max()
        .unwrap_or_default();
    let baseline = stress_summary(&baseline, detail);
    let stressed = stress_summary(&stressed, detail);
    Ok(StressTestReport {
        request,
        start_year: plan.first_year,
        horizon_years: plan.years as usize,
        ending_net_worth_delta: stressed.ending_net_worth - baseline.ending_net_worth,
        baseline,
        stressed,
        max_guardrail_cut_annual,
        years,
    })
}

fn stress_summary(projection: &Projection, opening: &PaycheckDetails) -> StressSummary {
    let mut peak = opening.opening_total;
    let mut worst: f64 = 0.0;
    let mut funded_years = projection.years.len();
    let mut first_shortfall_year = None;
    for (i, year) in projection.years.iter().enumerate() {
        peak = peak.max(year.ending_total);
        worst = worst.max(percent(peak - year.ending_total, peak).unwrap_or(0.0));
        if first_shortfall_year.is_none() && year.shortfall.0 > 0 {
            funded_years = i;
            first_shortfall_year = Some(year.year);
        }
    }
    StressSummary {
        ending_net_worth: projection
            .years
            .last()
            .expect("a valid plan has a year")
            .ending_total,
        first_shortfall_year,
        funded_years,
        worst_drawdown_percent: worst,
        cash_buffer_runway_years: cash_buffer_runway(&projection.years, opening),
    }
}

fn cash_buffer_runway(years: &[YearRow], opening: &PaycheckDetails) -> Option<f64> {
    let mut liquid = i128::from(opening.opening_cash.0) + i128::from(opening.opening_taxable.0);
    let mut draw_needed = false;
    for (i, year) in years.iter().enumerate() {
        // Beyond RMDs, the plan needs both what it withdrew and what it couldn't fund.
        let need = i128::from(year.withdrawn.0) + i128::from(year.shortfall.0);
        if need > liquid {
            return Some(i as f64 + liquid as f64 / need as f64);
        }
        liquid -= need;
        draw_needed |= need > 0;
    }
    draw_needed.then_some(years.len() as f64)
}

/// Compares the saved schedule with additional conversions on the full plan horizon.
pub fn roth_ladder(
    plan: &Plan,
    balances: &BTreeMap<i64, Cents>,
    upcoming: i32,
    request: Option<RothLadderRequest>,
) -> Result<RothLadderReport> {
    let baseline = retirement::project(plan, balances)?;
    let first = plan.first_year;
    let last = first + plan.years as i32 - 1;
    let request = request.unwrap_or_else(|| {
        let start_year = upcoming.clamp(first, last);
        let end_year = baseline
            .years
            .iter()
            .find(|row| row.rmd > Cents::ZERO)
            .filter(|row| row.year > start_year)
            .map_or((start_year + 4).min(last), |row| row.year - 1);
        RothLadderRequest {
            start_year,
            end_year,
            strategy: RothLadderStrategy::FillBracket {
                target_bracket_percent: 22,
                respect_irmaa_cliff: true,
            },
        }
    });
    let projected_plan = if plan.accounts.iter().any(|a| a.bucket == Bucket::Roth) {
        None
    } else {
        plan.accounts
            .iter()
            .find(|a| a.bucket == Bucket::Traditional)
            .map(|traditional| {
                let mut projected = plan.clone();
                let account_id = (i64::MIN..)
                    .find(|id| {
                        !balances.contains_key(id)
                            && plan.accounts.iter().all(|a| a.account_id != *id)
                    })
                    .expect("a free account ID for the preview");
                projected.accounts.push(retirement::PlanAccount {
                    account_id,
                    name: "Projected Roth".into(),
                    bucket: Bucket::Roth,
                    gain_percent: None,
                    inherited: false,
                    ..traditional.clone()
                });
                // The saved projection ignores conversions when there is no Roth destination.
                projected.roth_conversions.clear();
                projected
            })
    };
    let ladder =
        retirement::ladder_projection(projected_plan.as_ref().unwrap_or(plan), balances, request)?;
    let tables = Tables::load()?;
    let years: Vec<_> = baseline
        .years
        .iter()
        .zip(&ladder.years)
        .map(|(before, after)| {
            let year = before.year;
            let premium_year = year + IRMAA_LOOKBACK_YEARS;
            RothLadderYear {
                year,
                ages: before.ages.clone(),
                joint: plan.joint_in(year),
                planned_conversion: after.ladder_conversion,
                irmaa_premium_year: (plan.medicare_enrollees(premium_year) > 0)
                    .then_some(premium_year),
                baseline: roth_headroom(plan, &tables, before),
                ladder: roth_headroom(plan, &tables, after),
                tax_delta: after.income_tax - before.income_tax,
                rmd_before: before.rmd,
                rmd_after: after.rmd,
            }
        })
        .collect();
    let baseline = roth_totals(&baseline);
    let ladder = roth_totals(&ladder);
    Ok(RothLadderReport {
        request,
        bracket_rates: tables.rates.iter().map(|rate| *rate as i64).collect(),
        total_converted: years.iter().map(|row| row.planned_conversion).sum(),
        uses_projected_roth_account: projected_plan.is_some(),
        lifetime_tax_delta: ladder.lifetime_tax - baseline.lifetime_tax,
        lifetime_irmaa_delta: ladder.lifetime_irmaa - baseline.lifetime_irmaa,
        cumulative_rmd_delta: ladder.cumulative_rmd - baseline.cumulative_rmd,
        peak_rmd_delta: ladder.peak_rmd - baseline.peak_rmd,
        ending_net_worth_delta: ladder.ending_net_worth - baseline.ending_net_worth,
        baseline,
        ladder,
        years,
    })
}

fn roth_headroom(plan: &Plan, tables: &Tables, row: &YearRow) -> RothHeadroom {
    let bracket = tables.ordinary_bracket(plan, row.year, row.ordinary_taxable);
    RothHeadroom {
        marginal_federal_rate: tables.rates[bracket] as i64,
        federal_headroom: tables
            .ordinary_ceilings(plan, row.year)
            .nth(bracket)
            .map(|ceiling| ceiling - row.ordinary_taxable),
        irmaa_headroom: tables
            .next_irmaa_cliff(plan, row.year, row.agi)
            .map(|start| start - row.agi - Cents(1)),
    }
}

fn roth_totals(projection: &Projection) -> RothLadderTotals {
    let last = projection
        .years
        .last()
        .expect("a valid plan has at least one year");
    RothLadderTotals {
        lifetime_tax: projection.lifetime_tax,
        lifetime_irmaa: projection.years.iter().map(|y| y.irmaa).sum(),
        cumulative_rmd: projection.years.iter().map(|y| y.rmd).sum(),
        peak_rmd: projection
            .years
            .iter()
            .map(|y| y.rmd)
            .max()
            .unwrap_or_default(),
        ending_net_worth: last.ending_total,
        ending_roth_share_percent: percent(
            last.ending.get(&Bucket::Roth).copied().unwrap_or_default(),
            last.ending_total,
        ),
    }
}

#[derive(Clone, Copy)]
struct ClaimingTiming {
    birth_month: i32,
    start: i32,
}

impl ClaimingTiming {
    fn age_months(self) -> i32 {
        (self.start - self.birth_month).clamp(62 * 12, 70 * 12)
    }
}

fn claiming_factor(age_months: i32) -> i128 {
    // Units of 1/3600 keep both early reductions and delayed credits exact.
    let early = (67 * 12 - age_months).max(0);
    let late = (age_months - 67 * 12).max(0);
    i128::from(3600 - early.min(36) * 20 - (early - 36).max(0) * 15 + late * 24)
}

fn claiming_money(value: i128) -> Result<Cents> {
    i64::try_from(value)
        .map(Cents)
        .map_err(|_| "The Social Security preview amounts are too large.".into())
}

fn shift_claim_month(date: &str, shift: i32) -> String {
    let month = retirement::month(date).expect("validated month") + shift;
    format!("{:04}-{:02}", month / 12, month % 12 + 1)
}

fn plan_for_claiming(
    plan: &Plan,
    timings: [Option<ClaimingTiming>; 2],
    ages: [Option<u32>; 2],
) -> Result<Plan> {
    let mut adjusted = plan.clone();
    for stream in adjusted
        .income
        .iter_mut()
        .filter(|s| s.kind == IncomeKind::SocialSecurity)
    {
        let owner = plan
            .people
            .iter()
            .position(|p| p.id == stream.owner)
            .expect("validated owner");
        let (Some(timing), Some(age)) = (timings[owner], ages[owner]) else {
            continue;
        };
        let target_age = age as i32 * 12;
        let shift = timing.birth_month + target_age - timing.start;
        // Shift the owner's schedule as a unit so separate payment periods keep their lengths and offsets.
        stream.start = shift_claim_month(&stream.start, shift);
        stream.end = stream
            .end
            .as_deref()
            .map(|end| shift_claim_month(end, shift));
        let saved_factor = claiming_factor(timing.age_months());
        let scaled = i128::from(stream.monthly.0) * claiming_factor(target_age);
        stream.monthly = claiming_money((scaled + saved_factor / 2) / saved_factor)?;
    }
    Ok(adjusted)
}

fn claiming_cost(projection: &Projection) -> i128 {
    i128::from(projection.lifetime_tax.0)
        + projection
            .years
            .iter()
            .map(|row| i128::from(row.irmaa.0))
            .sum::<i128>()
}

fn claiming_breakeven(
    projection: &Projection,
    age_62: &Projection,
    birth_year: i32,
) -> Option<u32> {
    let mut benefits = 0i128;
    let mut early_benefits = 0i128;
    projection
        .years
        .iter()
        .zip(&age_62.years)
        .find_map(|(row, early)| {
            benefits += i128::from(row.social_security.0);
            early_benefits += i128::from(early.social_security.0);
            (benefits > 0 && benefits >= early_benefits).then_some((row.year - birth_year) as u32)
        })
}

fn claiming_summary(
    id: &'static str,
    label: &'static str,
    ages: [Option<u32>; 2],
    projection: &Projection,
    lifetime_after_tax_ss: Cents,
    joint: bool,
) -> Result<ClaimingStrategySummary> {
    let years = &projection.years;
    let lifetime_gross_ss =
        claiming_money(years.iter().map(|y| i128::from(y.social_security.0)).sum())?;
    let survivor_annual_ss = if joint {
        let largest = years
            .iter()
            .map(|y| y.largest_monthly_social_security)
            .max()
            .unwrap_or_default();
        Some(claiming_money(i128::from(largest.0) * 12)?)
    } else {
        None
    };
    Ok(ClaimingStrategySummary {
        id,
        label,
        primary_age: ages[0],
        spouse_age: ages[1],
        first_full_year_benefit: years
            .iter()
            .find(|y| y.full_year_social_security)
            .map_or(Cents::ZERO, |y| y.social_security),
        lifetime_gross_ss,
        lifetime_after_tax_ss,
        lifetime_tax_and_irmaa_delta: Cents::ZERO,
        ending_net_worth: years
            .last()
            .expect("a valid plan has at least one year")
            .ending_total,
        ending_net_worth_delta: Cents::ZERO,
        breakeven_age_vs_62: None,
        survivor_annual_ss,
    })
}

pub fn ss_claiming(
    plan: &Plan,
    balances: &BTreeMap<i64, Cents>,
    birth_months: &BTreeMap<String, u32>,
    custom: Option<ClaimingRequest>,
) -> Result<SocialSecurityClaimingReport> {
    let joint = plan.people.len() == 2 && plan.joint();
    if let Some(request) = custom {
        if !(62..=70).contains(&request.primary_claim_age)
            || request
                .spouse_claim_age
                .is_some_and(|age| !(62..=70).contains(&age))
        {
            return Err("Choose claiming ages between 62 and 70.".into());
        }
        if request.spouse_claim_age.is_some() && !joint {
            return Err("Choose a spouse claiming age for a joint plan.".into());
        }
    }
    let mut report = SocialSecurityClaimingReport::default();
    if !plan
        .income
        .iter()
        .any(|s| s.kind == IncomeKind::SocialSecurity)
    {
        return Ok(report);
    }
    let (baseline, baseline_net) = retirement::project_with_after_tax_ss(plan, balances)?;
    let mut timings = [None; 2];
    for (timing, person) in timings
        .iter_mut()
        .zip(&plan.people)
        .take(if joint { 2 } else { 1 })
    {
        let start = plan
            .income
            .iter()
            .filter(|s| s.kind == IncomeKind::SocialSecurity && s.owner == person.id)
            .filter_map(|s| retirement::month(&s.start))
            .min();
        let Some(start) = start else { continue };
        let birth = birth_months
            .get(&person.id)
            .copied()
            .filter(|m| (1..=12).contains(m));
        let birth_month = person.birth_year * 12 + birth.map_or(start % 12, |m| m as i32 - 1);
        let dates = ClaimingTiming { birth_month, start };
        report.uses_estimated_claim_dates |=
            birth.is_none() || start - birth_month != dates.age_months();
        *timing = Some(dates);
    }
    let saved_ages = timings.map(|dates| dates.map(|dates| (dates.age_months() / 12) as u32));
    let mut saved = claiming_summary(
        "baseline",
        "Saved plan",
        saved_ages,
        &baseline,
        baseline_net,
        joint,
    )?;
    let baseline_cost = claiming_cost(&baseline);
    let presets = [
        ("age_62", "Age 62", [Some(62); 2]),
        ("fra_67", "FRA (67)", [Some(67); 2]),
        ("age_70", "Age 70", [Some(70); 2]),
    ];
    let custom = custom.map(|request| {
        (
            "custom",
            "Custom",
            [Some(request.primary_claim_age), request.spouse_claim_age],
        )
    });
    let mut age_62 = None;
    for (id, label, requested) in presets.into_iter().chain(custom) {
        let plan = plan_for_claiming(plan, timings, requested)?;
        let (projection, net) = retirement::project_with_after_tax_ss(&plan, balances)?;
        let ages = std::array::from_fn(|i| saved_ages[i].map(|age| requested[i].unwrap_or(age)));
        let mut strategy = claiming_summary(id, label, ages, &projection, net, joint)?;
        strategy.lifetime_tax_and_irmaa_delta =
            claiming_money(claiming_cost(&projection) - baseline_cost)?;
        strategy.ending_net_worth_delta = claiming_money(
            i128::from(strategy.ending_net_worth.0) - i128::from(saved.ending_net_worth.0),
        )?;
        let birth_year = plan.people[0].birth_year;
        if let Some(early) = &age_62 {
            strategy.breakeven_age_vs_62 = claiming_breakeven(&projection, early, birth_year);
        } else {
            saved.breakeven_age_vs_62 = claiming_breakeven(&baseline, &projection, birth_year);
            age_62 = Some(projection);
        }
        report.strategies.push(strategy);
    }
    report.has_social_security = true;
    report.baseline_primary_age = saved_ages[0];
    report.baseline_spouse_age = saved_ages[1];
    report.baseline = Some(saved);
    Ok(report)
}

fn horizon(
    plan: &Plan,
    balances: &BTreeMap<i64, Cents>,
    baseline: &Projection,
    shock: f64,
) -> Result<Horizon> {
    let stressed = (shock != 0.0)
        .then(|| retirement::paycheck_projection(plan, balances, shock))
        .transpose()?;
    let end = |p: &Projection| {
        p.years
            .last()
            .expect("a valid plan has at least one year")
            .ending_total
    };
    let depleted = |p: &Projection| {
        p.years
            .iter()
            .find(|row| row.ending_total == Cents::ZERO)
            .map(|row| row.year)
    };
    let forecast = stressed.as_ref().unwrap_or(baseline);
    Ok(Horizon {
        last_year: plan.first_year + plan.years as i32 - 1,
        depleted_year: depleted(forecast),
        ending_balance: end(forecast),
        shortfall_year: forecast
            .years
            .iter()
            .find(|row| row.shortfall.0 > 0)
            .map(|row| row.year),
        unshocked_ending_balance: end(baseline),
        unshocked_depleted_year: depleted(baseline),
    })
}

fn tax_window(plan: &Plan, balances: &BTreeMap<i64, Cents>, row: &YearRow) -> Result<TaxWindow> {
    let tables = Tables::load()?;
    let year = row.year;
    let joint = plan.joint_in(year);
    let bracket = tables.ordinary_bracket(plan, year, row.ordinary_taxable);
    let bracket_percent = tables.rates[bracket] as i64;
    let ceilings = || tables.ordinary_ceilings(plan, year);
    let bracket_floor = ceilings().take(bracket).last().unwrap_or_default();
    let bracket_ceiling = ceilings().nth(bracket);
    let premium_year = year + IRMAA_LOOKBACK_YEARS;
    let irmaa = &tables.irmaa;
    let irmaa_applies = plan.medicare_enrollees(premium_year) > 0;
    let tiers = || tables.irmaa_tiers(plan, year);
    let irmaa_tier = tiers().take_while(|start| *start <= row.agi.0).count();
    let irmaa_floor = tiers()
        .take(irmaa_tier)
        .next_back()
        .map_or(Cents::ZERO, Cents);
    let next_irmaa_cliff = tiers().nth(irmaa_tier).map(Cents);
    let roth_conversion_headroom = retirement::ladder_projection(
        plan,
        balances,
        RothLadderRequest {
            start_year: year,
            end_year: year,
            strategy: RothLadderStrategy::FillBracket {
                target_bracket_percent: bracket_percent,
                respect_irmaa_cliff: true,
            },
        },
    )?
    .years[0]
        .ladder_conversion;

    Ok(TaxWindow {
        joint,
        bracket_percent,
        ordinary_taxable: row.ordinary_taxable,
        bracket_floor,
        bracket_ceiling,
        bracket_room: bracket_ceiling.map(|top| top - row.ordinary_taxable),
        magi: row.agi,
        premium_year,
        irmaa_table_year: irmaa.premium_year,
        irmaa_applies,
        irmaa_tier,
        irmaa_floor,
        next_irmaa_cliff,
        irmaa_distance: next_irmaa_cliff.map(|cliff| cliff - row.agi),
        roth_conversion_headroom,
    })
}

fn spending_guardrail(
    plan: &Plan,
    balances: &BTreeMap<i64, Cents>,
    row: &YearRow,
    detail: &PaycheckDetails,
    need: Cents,
) -> Result<Guardrail> {
    let (rate, limit, label, reference) = if plan.two_budgets.is_some() {
        let invested = detail.opening_total - detail.opening_cash;
        (
            percent(row.decum, invested),
            retirement::sustainable_decum_rate(plan, balances, retirement::DECUM_TARGET_PERCENT)?,
            "Decum rate",
            "the rate funded in 90% of simulated markets",
        )
    } else {
        // shortcut: single-budget plans use a screening rate until the sustainable rate supports them.
        (
            percent(need, detail.opening_total),
            Some(4.0),
            "Portfolio draw",
            "the 4% screening rate",
        )
    };
    let (status, summary) = match (rate, limit) {
        _ if row.shortfall.0 > 0 => (Status::Action, "The planned income and available accounts fall short of the spending target after taxes and Medicare.".into()),
        (_, None) => (Status::Action, "Fewer than 90% of simulated markets cover the plan even with a zero Decum rate.".into()),
        (Some(rate), Some(limit)) if rate > limit => (Status::Action, format!("The {label} exceeds {reference}.")),
        (Some(rate), Some(limit)) if rate > 0.0 && rate >= limit * 0.9 => (Status::Watch, format!("The {label} is close to {reference}.")),
        (Some(_), Some(_)) => (Status::Ok, format!("The {label} is within {reference}.")),
        (None, Some(_)) if need.0 > 0 => (Status::Watch, "Cash covers the planned draw. A Decum rate needs an invested balance.".into()),
        (None, Some(_)) => (Status::Ok, "Scheduled income covers spending, taxes and Medicare.".into()),
    };
    let metric = match (rate, limit) {
        (Some(draw), Some(limit)) => format!("{draw:.2}% / {limit:.2}%"),
        (Some(draw), None) => format!("{draw:.2}%"),
        (None, _) => "Rate unavailable".into(),
    };
    Ok(Guardrail {
        id: "spending",
        title: "Spending rate",
        status,
        summary,
        metric,
    })
}

fn cash_guardrail(cash: Cents, need: Cents) -> Guardrail {
    let (status, summary, metric) = if need.0 == 0 {
        (
            Status::Ok,
            "Scheduled income covers spending, taxes and Medicare this year.",
            "No draw needed".into(),
        )
    } else {
        let months = 12.0 * cash.0 as f64 / need.0 as f64;
        let (status, summary) = if months < 6.0 {
            (
                Status::Action,
                "Cash reserves cover less than six months of planned portfolio draw.",
            )
        } else if months < 12.0 {
            (
                Status::Watch,
                "Cash reserves cover six to twelve months of planned portfolio draw.",
            )
        } else {
            (
                Status::Ok,
                "Cash reserves cover at least a year of planned portfolio draw.",
            )
        };
        (status, summary, format!("{months:.1} months"))
    };
    Guardrail {
        id: "cash",
        title: "Cash reserve runway",
        status,
        summary: summary.into(),
        metric,
    }
}

const ORIGINAL_OWNER_SCOPE: &str =
    "Estimates cover the owners' own IRAs only; mark any inherited IRA under Retirement, Accounts.";

fn rmd_guardrail(
    plan: &Plan,
    balances: &BTreeMap<i64, Cents>,
    projection: &Projection,
) -> Guardrail {
    let year = plan.first_year;
    let missing = plan.accounts.iter().any(|a| {
        a.bucket == Bucket::Traditional
            && !balances.contains_key(&a.account_id)
            && plan.people.iter().any(|p| {
                p.id == a.owner
                    && [year, year + 1].into_iter().any(|y| {
                        retirement::lives(p, y)
                            && y - p.birth_year >= retirement::rmd_age(p.birth_year)
                    })
            })
    });
    let inherited: Vec<&str> = plan
        .accounts
        .iter()
        .filter(|a| {
            a.bucket == Bucket::Traditional
                && a.inherited
                && balances.get(&a.account_id).is_none_or(|b| b.0 > 0)
        })
        .map(|a| a.name.as_str())
        .collect();
    let upcoming = projection.years.iter().find(|row| row.rmd.0 > 0);
    let (status, summary, metric) = match upcoming {
        _ if missing => (Status::Action, "A traditional account is missing a balance near an RMD year. Import its balance to estimate the distribution.".into(), "Balance needed".into()),
        _ if !inherited.is_empty() => (Status::Action, format!(
            "{} {} an inherited IRA. Its required distributions follow beneficiary rules, which this projection doesn't model: it applies the owner's age and the Uniform Lifetime Table instead. Check the beneficiary distribution due with the custodian.",
            inherited.join(" and "),
            if inherited.len() == 1 { "is" } else { "are" },
        ), "Review inherited IRA".into()),
        Some(rmd) if rmd.year == year => (Status::Ok, format!("Traditional accounts cover this year's estimated required distribution. {ORIGINAL_OWNER_SCOPE} Check actual distributions in the RMD tracker."), format!("${}", rmd.rmd)),
        Some(rmd) => (Status::Watch, format!("The first required distribution in this projection is in {}. The plan includes it in that year's paycheck. {ORIGINAL_OWNER_SCOPE}", rmd.year), format!("{} · ${}", rmd.year, rmd.rmd)),
        None => (Status::Ok, format!("The projection shows zero required distributions through the plan horizon. {ORIGINAL_OWNER_SCOPE}"), "None projected for owners".into()),
    };
    Guardrail {
        id: "rmd",
        title: "Required distributions",
        status,
        summary,
        metric,
    }
}

fn shock_guardrail(horizon: &Horizon, shock: f64) -> Guardrail {
    let (status, summary) = if let Some(year) = horizon.shortfall_year {
        let path = if shock == 0.0 { "expected" } else { "stressed" };
        (
            Status::Action,
            format!("The {path} scenario falls short of planned spending in {year}."),
        )
    } else if shock == 0.0 {
        (Status::Ok, "The expected path funds the plan through its last year. Move the shock slider to test an early stock loss.".into())
    } else if horizon.ending_balance < horizon.unshocked_ending_balance {
        (Status::Watch, "An early stock loss reduces the ending balance. The stressed path still funds the projected spending.".into())
    } else {
        (Status::Watch, "The stressed path funds the projected spending. Spending rules can adjust the budget after a stock loss.".into())
    };
    Guardrail {
        id: "sequence",
        title: "Early market loss",
        status,
        summary,
        metric: format!("{shock:.0}% stock shock"),
    }
}

fn roth_guardrail(
    window: &TaxWindow,
    converted: Cents,
    requested: Cents,
    before_extra: Option<&YearRow>,
) -> Guardrail {
    let room = window.roth_conversion_headroom;
    let (status, summary) = if converted < requested {
        (
            Status::Action,
            "The plan's traditional balances and Roth destination support less than the requested conversion.",
        )
    } else if window.irmaa_applies && before_extra.is_some_and(|row| row.agi < window.irmaa_floor) {
        (
            Status::Action,
            "The extra conversion crosses a projected Medicare surcharge cliff.",
        )
    } else if before_extra.is_some_and(|p| {
        p.ordinary_taxable <= window.bracket_floor && window.ordinary_taxable > window.bracket_floor
    }) && window.bracket_floor.0 > 0
    {
        (
            Status::Watch,
            "The extra conversion raises the projected federal marginal bracket.",
        )
    } else if window.irmaa_applies
        && window
            .irmaa_distance
            .is_some_and(|gap| gap <= crate::tax_year::IRMAA_MARGIN)
    {
        (
            Status::Watch,
            "Projected income is within $2,000 of the next Medicare surcharge cliff.",
        )
    } else if room.0 == 0 {
        (
            Status::Watch,
            "There is no additional conversion room under the bracket, surcharge and funding limits.",
        )
    } else {
        (
            Status::Ok,
            "The plan has room for an additional conversion within the modeled tax and funding limits.",
        )
    };
    Guardrail {
        id: "roth",
        title: "Roth conversion window",
        status,
        summary: summary.into(),
        metric: format!("${room} additional"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::retirement::{IncomeKind, PlanAccount, Stream, tests::plan};

    #[test]
    fn cash_refill_covers_the_gap_in_tax_order_and_skips_a_surplus() {
        let mut plan = plan();
        plan.people[0].birth_year = plan.first_year - 65;
        plan.monthly_spending = Cents(100);
        let sources = [
            (Bucket::Cash, 300),
            (Bucket::Taxable, 200),
            (Bucket::Traditional, 300),
            (Bucket::Hsa, 100),
            (Bucket::Roth, 500),
        ];
        let mut snapshot = RebalanceSnapshot::default();
        for (i, (bucket, balance)) in sources.into_iter().enumerate() {
            let id = i as i64 + 1;
            plan.accounts.push(account(id, bucket));
            snapshot.accounts.insert(id, (bucket, Some(Cents(balance))));
        }
        let run = |target_cash_months| {
            rebalance_refill(
                &plan,
                &snapshot,
                plan.first_year,
                RebalanceRefillRequest {
                    target_cash_months,
                    ..Default::default()
                },
            )
            .unwrap()
        };

        let report = run(12);
        assert_eq!(report.current_cash, Cents(300));
        assert_eq!(report.current_cash_months, Some(3.0));
        assert_eq!(report.target_cash, Cents(1200));
        assert_eq!(report.cash_gap, Cents(900));
        assert_eq!(
            report
                .cash_refill_steps
                .iter()
                .map(|step| (step.source_bucket.as_str(), step.amount))
                .collect::<Vec<_>>(),
            [
                ("Taxable", Cents(200)),
                ("Traditional", Cents(300)),
                ("HSA", Cents(100)),
                ("Roth", Cents(300))
            ]
        );

        let surplus = run(2);
        assert_eq!(surplus.cash_gap, Cents(-100));
        assert!(surplus.cash_refill_steps.is_empty());
        assert!(!surplus.has_allocation_policy);
        assert!(surplus.allocation_drifts.is_empty());
        assert!(surplus.summary_note.contains("Set allocation targets"));
    }

    #[test]
    fn drift_uses_policy_weights_and_prefers_sheltered_trims_when_requested() {
        use crate::{allocation, asset_classes};

        let mut plan = plan();
        plan.accounts = vec![account(1, Bucket::Taxable), account(2, Bucket::Traditional)];
        let snapshot = RebalanceSnapshot {
            accounts: BTreeMap::from([
                (1, (Bucket::Taxable, Some(Cents(6_500)))),
                (2, (Bucket::Traditional, Some(Cents(3_500)))),
            ]),
            policy: allocation::Policy {
                note: "Synthetic allocation".into(),
                classes: asset_classes::default_classes(),
                targets: [
                    ("us-stocks", "50"),
                    ("bonds", "35.00"),
                    ("intl-stocks", "15.0"),
                ]
                .into_iter()
                .map(|(class_id, percent)| allocation::Target {
                    class_id: class_id.into(),
                    percent: percent.into(),
                })
                .collect(),
                mappings: vec![allocation::Classification {
                    security_id: "previous-fund".into(),
                    class_id: Some("bonds".into()),
                    reason: "Former holding".into(),
                }],
                ..Default::default()
            },
            holdings: [
                (1, "VOO", 2_500),
                (2, "VOO", 3_500),
                (1, "BND", 2_500),
                (1, "VXUS", 1_500),
            ]
            .into_iter()
            .map(|(account_id, symbol, value)| allocation::ValuedHolding {
                account_id,
                security_id: symbol.into(),
                symbol: symbol.into(),
                name: None,
                value: Cents(value),
            })
            .collect(),
            ..Default::default()
        };
        let run = |drift_threshold_bps, prefer_tax_sheltered_rebalance| {
            rebalance_refill(
                &plan,
                &snapshot,
                plan.first_year,
                RebalanceRefillRequest {
                    drift_threshold_bps,
                    prefer_tax_sheltered_rebalance,
                    ..Default::default()
                },
            )
            .unwrap()
        };
        let row = |report: &RebalanceRefillReport, name| {
            report
                .allocation_drifts
                .iter()
                .position(|row| row.asset_class == name)
                .unwrap()
        };
        let report = run(500, true);
        assert!(report.has_allocation_policy);
        assert!(report.rebalance_needed);
        assert_eq!(report.max_abs_drift_bps, 1000);
        let stocks = &report.allocation_drifts[row(&report, "US stocks")];
        assert_eq!(
            (stocks.current_value, stocks.target_value),
            (Cents(6_000), Cents(5_000))
        );
        assert_eq!(
            (stocks.current_bps, stocks.target_bps, stocks.drift_bps),
            (6000, 5000, 1000)
        );
        assert_eq!(
            (
                stocks.action.as_str(),
                stocks.suggested_trade,
                stocks.exceeds_band
            ),
            ("trim", Cents(-1_000), true)
        );
        assert_eq!(
            stocks.preferred_trade_bucket.as_deref(),
            Some("Traditional")
        );
        let bonds = &report.allocation_drifts[row(&report, "Bonds")];
        assert_eq!(
            (
                bonds.action.as_str(),
                bonds.suggested_trade,
                bonds.exceeds_band
            ),
            ("add", Cents(1_000), true)
        );
        let intl = &report.allocation_drifts[row(&report, "International stocks")];
        assert_eq!(
            (
                intl.action.as_str(),
                intl.suggested_trade,
                intl.exceeds_band
            ),
            ("hold", Cents::ZERO, false)
        );

        let taxable_first = run(500, false);
        assert_eq!(
            taxable_first.allocation_drifts[row(&taxable_first, "US stocks")]
                .preferred_trade_bucket
                .as_deref(),
            Some("Taxable")
        );
        let at_band = run(1000, true);
        assert!(!at_band.rebalance_needed);
        assert!(
            at_band
                .allocation_drifts
                .iter()
                .all(|row| row.action == "hold" && row.suggested_trade == Cents::ZERO)
        );
    }

    #[test]
    fn modeled_rmd_and_taxable_money_market_fund_first_without_double_counting() {
        let mut plan = plan();
        plan.accounts = vec![
            account(1, Bucket::Cash),
            account(2, Bucket::Taxable),
            account(3, Bucket::Traditional),
        ];
        plan.monthly_spending = Cents(100);
        let snapshot = RebalanceSnapshot {
            accounts: BTreeMap::from([
                (1, (Bucket::Cash, Some(Cents(300)))),
                (2, (Bucket::Taxable, None)),
                (3, (Bucket::Traditional, Some(Cents(2_650)))),
            ]),
            holdings: [("SPAXX", 100), ("VOO", 200)]
                .into_iter()
                .map(|(symbol, value)| crate::allocation::ValuedHolding {
                    account_id: 2,
                    security_id: symbol.into(),
                    symbol: symbol.into(),
                    name: None,
                    value: Cents(value),
                })
                .collect(),
            ..Default::default()
        };
        let report = rebalance_refill(
            &plan,
            &snapshot,
            plan.first_year,
            RebalanceRefillRequest {
                target_cash_months: 60,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(report.cash_gap, Cents(5_700));
        assert_eq!(
            report
                .cash_refill_steps
                .iter()
                .map(|step| (step.source_bucket.as_str(), step.amount))
                .collect::<Vec<_>>(),
            [
                ("Modeled RMDs", Cents(100)),
                ("Taxable brokerage liquidity", Cents(100)),
                ("Taxable", Cents(200)),
                ("Traditional", Cents(2_550)),
            ]
        );
        assert!(report.summary_note.contains("27.50 USD"));
    }

    #[test]
    fn rebalance_request_checks_its_bounds_and_rejects_unknown_inputs() {
        let default: RebalanceRefillRequest = serde_json::from_str("{}").unwrap();
        assert_eq!(
            (
                default.target_cash_months,
                default.drift_threshold_bps,
                default.prefer_tax_sheltered_rebalance
            ),
            (12, 500, true)
        );
        for (months, band) in [(0, 50), (60, 2000)] {
            let request = RebalanceRefillRequest {
                target_cash_months: months,
                drift_threshold_bps: band,
                ..default
            };
            assert!(request.validate().is_ok());
        }
        for (months, band) in [(61, 500), (12, 49), (12, 2001), (12, -1)] {
            let request = RebalanceRefillRequest {
                target_cash_months: months,
                drift_threshold_bps: band,
                ..default
            };
            let error = rebalance_refill(&plan(), &RebalanceSnapshot::default(), 2027, request)
                .unwrap_err();
            assert!(error.starts_with(if months > 60 {
                "Choose a cash target"
            } else {
                "Choose a drift band"
            }));
        }
        for input in [
            r#"{"target_cash_months":-1}"#,
            r#"{"target_cash_months":12.5}"#,
            r#"{"drift_treshold_bps":500}"#,
        ] {
            assert!(
                serde_json::from_str::<RebalanceRefillRequest>(input).is_err(),
                "{input}"
            );
        }
    }

    #[test]
    fn rebalance_checks_cash_sum_and_gap_overflow() {
        let mut plan = plan();
        plan.accounts = vec![account(1, Bucket::Cash), account(2, Bucket::Cash)];
        plan.monthly_spending = Cents(1);
        let mut snapshot = RebalanceSnapshot {
            accounts: BTreeMap::from([
                (1, (Bucket::Cash, Some(Cents(i64::MAX)))),
                (2, (Bucket::Cash, Some(Cents(1)))),
            ]),
            ..Default::default()
        };
        for overflowing_cash in [i64::MAX, i64::MIN] {
            snapshot
                .accounts
                .insert(1, (Bucket::Cash, Some(Cents(overflowing_cash))));
            let error = rebalance_refill(
                &plan,
                &snapshot,
                plan.first_year,
                RebalanceRefillRequest::default(),
            )
            .unwrap_err();
            assert_eq!(error, "The portfolio amounts are too large to preview.");
        }
    }

    #[test]
    fn checkin_packet_includes_refill_and_escapes_the_saved_asset_class_name() {
        use crate::allocation::{AssetClass, Classification, Policy, Target, ValuedHolding};

        let mut plan = plan();
        plan.accounts = vec![account(1, Bucket::Cash), account(2, Bucket::Taxable)];
        plan.monthly_spending = Cents(100);
        let balances = BTreeMap::from([(1, Cents(300)), (2, Cents(2_000))]);
        let as_of = format!("{}-01-01", plan.dollars_year);
        let snapshot = RebalanceSnapshot {
            as_of: as_of.clone(),
            accounts: BTreeMap::from([
                (1, (Bucket::Cash, Some(balances[&1]))),
                (2, (Bucket::Taxable, Some(balances[&2]))),
            ]),
            policy: Policy {
                note: "Synthetic allocation".into(),
                classes: vec![AssetClass {
                    id: "sample".into(),
                    name: r#"Asset <script> & " ' https://example.invalid"#.into(),
                }],
                mappings: vec![Classification {
                    security_id: "SAMPLE".into(),
                    class_id: Some("sample".into()),
                    reason: "Synthetic fund".into(),
                }],
                targets: vec![Target {
                    class_id: "sample".into(),
                    percent: "100".into(),
                }],
                ..Default::default()
            },
            holdings: vec![ValuedHolding {
                account_id: 2,
                security_id: "SAMPLE".into(),
                symbol: "SAMPLE".into(),
                name: None,
                value: balances[&2],
            }],
            ..Default::default()
        };
        let packet = checkin_packet(
            &plan,
            &balances,
            &BTreeMap::new(),
            plan.first_year,
            &as_of,
            CheckInRequest {
                rebalance: Some(RebalanceRefillRequest {
                    target_cash_months: 6,
                    ..Default::default()
                }),
                ..Default::default()
            },
            CheckInSnapshots {
                rebalance: Some(&snapshot),
                ..Default::default()
            },
        )
        .unwrap();

        assert!(
            packet
                .html
                .contains("<h2>Cash Refill &amp; Portfolio Rebalancing</h2>")
        );
        assert!(
            packet
                .html
                .contains("Asset &lt;script&gt; &amp; &quot; &#39; https&#58;//example.invalid")
        );
        assert!(!packet.html.contains("<script"));
        assert!(!packet.html.contains("href="));
        assert!(!packet.html.contains("https://"));
        assert!(
            packet
                .markdown
                .contains("## Cash Refill & Portfolio Rebalancing")
        );
        assert!(packet.markdown.contains("3.0 months"));
        assert!(packet.markdown.contains("| Taxable | $3.00 |"));
    }

    #[test]
    fn harvest_amounts_without_a_recorded_match_are_never_called_safe() {
        // A $1,000 loss with known basis. A spouse's IRA feed may be missing,
        // so no recorded match does not establish eligibility.
        let plan = healthcare_plan();
        let holding = HarvestHolding {
            account_name: "Sample brokerage".into(),
            symbol: "SYNLOSS".into(),
            market_value: Cents(100_000),
            cost_basis: Some(Cents(200_000)),
        };
        let unmatched = HarvestSnapshot {
            as_of: "2026-11-30".into(),
            holdings: vec![holding],
            acquisitions: vec![],
        };
        let report = harvest_planner(&unmatched, HarvestPlannerRequest::default()).unwrap();
        assert_eq!(report.unmatched_harvestable_loss, Cents(100_000));
        assert_eq!(report.estimated_tax_savings, Cents(24_000));
        assert!(report.coverage_note.starts_with("Coverage is incomplete."));
        let packet = checkin_packet(
            &plan,
            &BTreeMap::from([(1, Cents(1_000_000))]),
            &BTreeMap::new(),
            plan.first_year,
            &unmatched.as_of,
            CheckInRequest {
                harvest: Some(HarvestPlannerRequest::default()),
                ..Default::default()
            },
            CheckInSnapshots {
                harvest: Some(&unmatched),
                ..Default::default()
            },
        )
        .unwrap();
        for export in [&packet.markdown, &packet.html] {
            assert!(!export.to_lowercase().contains("safe harvestable"));
            assert!(export.contains("Loss without a recorded matching acquisition"));
            assert!(export.contains("Tax savings if no wash sale applies"));
            assert!(export.contains("Coverage is incomplete."));
            assert!(export.contains("not confirmed eligible losses"));
        }

        // Control: a recorded replacement purchase blocks the loss.
        let matched = HarvestSnapshot {
            acquisitions: vec![HarvestAcquisition {
                account_name: "Sample spouse IRA".into(),
                symbol: "SYNLOSS".into(),
                as_of: "2026-11-20".into(),
            }],
            ..unmatched
        };
        let report = harvest_planner(&matched, HarvestPlannerRequest::default()).unwrap();
        assert_eq!(report.unmatched_harvestable_loss, Cents::ZERO);
        assert_eq!(report.wash_sale_blocked_loss, Cents(100_000));
        assert_eq!(report.estimated_tax_savings, Cents::ZERO);
    }

    #[test]
    fn checkin_harvest_section_uses_the_snapshot_and_escapes_candidate_text() {
        let plan = healthcare_plan();
        let snapshot = HarvestSnapshot {
            as_of: "2026-11-30".into(),
            holdings: vec![HarvestHolding {
                account_name: "Sample <script> & \" ' https://example.invalid".into(),
                symbol: "SYN<img onerror=alert(1)>".into(),
                market_value: Cents(120_000),
                cost_basis: Some(Cents(200_000)),
            }],
            acquisitions: vec![HarvestAcquisition {
                account_name: "Sample Roth </td><script>alert(1)</script>".into(),
                symbol: "SYN<img onerror=alert(1)>".into(),
                as_of: "2026-11-25".into(),
            }],
        };
        let packet = |harvest| {
            checkin_packet(
                &plan,
                &BTreeMap::from([(1, Cents(1_000_000))]),
                &BTreeMap::new(),
                plan.first_year,
                &snapshot.as_of,
                CheckInRequest {
                    harvest,
                    ..Default::default()
                },
                CheckInSnapshots {
                    harvest: Some(&snapshot),
                    ..Default::default()
                },
            )
            .unwrap()
        };
        let included = packet(Some(HarvestPlannerRequest::default()));
        assert!(
            included
                .markdown
                .contains("## Tax-Loss Harvesting & Wash-Sale Guardrail")
        );
        assert!(included.markdown.contains("2026-12-26"));
        assert!(
            included
                .html
                .contains("<h2>Tax-Loss Harvesting &amp; Wash-Sale Guardrail</h2>")
        );
        assert!(
            included
                .html
                .contains("Sample &lt;script&gt; &amp; &quot; &#39; https&#58;//example.invalid")
        );
        assert!(included.html.contains("SYN&lt;img onerror=alert(1)&gt;"));
        assert!(
            included
                .html
                .contains("Sample Roth &lt;/td&gt;&lt;script&gt;alert(1)&lt;/script&gt;")
        );
        for tag in ["<script", "<img", "href=", "https://"] {
            assert!(!included.html.contains(tag));
        }
        assert!(!packet(None).markdown.contains("Tax-Loss Harvesting"));
    }

    fn healthcare_plan() -> Plan {
        let mut plan = plan();
        plan.accounts = vec![account(1, Bucket::Cash)];
        plan
    }

    #[test]
    fn drawdown_current_rows_match_the_projection_and_win_ties() {
        let mut plan = healthcare_plan();
        plan.monthly_spending = Cents(100_000);
        plan.spending.rule = retirement::SpendingRule::Dynamic;
        plan.spending.floor_percent = 0.0;
        let balances = BTreeMap::from([(1, Cents(plan.monthly_spending.0 * 300))]);
        let expected = retirement::project(&plan, &balances).unwrap();
        plan.withdrawal_order.clear();
        let report = drawdown_strategy(
            &plan,
            &balances,
            plan.first_year,
            serde_json::from_str("{}").unwrap(),
        )
        .unwrap();

        assert_eq!(report.baseline_order_id, "plan_current");
        assert_eq!(report.baseline_spending_rule, "dynamic");
        assert_eq!(report.order_comparisons.len(), 4);
        assert_eq!(report.spending_comparisons.len(), 4);
        for option in [&report.order_comparisons, &report.spending_comparisons] {
            let current: Vec<_> = option.iter().filter(|option| option.is_current).collect();
            assert_eq!(current.len(), 1);
            let baseline = current[0];
            assert_eq!(
                baseline.ending_net_worth,
                expected.years.last().unwrap().ending_total
            );
            assert_eq!(baseline.lifetime_taxes, expected.lifetime_tax);
            assert_eq!(baseline.ending_net_worth_delta, Cents::ZERO);
            assert_eq!(baseline.lifetime_tax_delta, Cents::ZERO);
            assert_eq!(baseline.first_shortfall_year, None);
        }
        assert_eq!(report.best_order_id, "plan_current");
        assert_eq!(report.best_spending_rule_id, "dynamic");
        assert!(plan.withdrawal_order.is_empty());
    }

    #[test]
    fn drawdown_orders_and_rules_change_taxes_rmds_and_ending_balances() {
        let mut plan = healthcare_plan();
        plan.years = 8;
        plan.people.truncate(1);
        plan.people[0].birth_year = plan.first_year - 69;
        plan.state = Some("VA".into());
        plan.monthly_spending = Cents(1_000_000);
        plan.assumptions.inflation_percent = 2.0;
        plan.assumptions.stocks_return_percent = 7.0;
        plan.assumptions.bonds_return_percent = 2.0;
        plan.accounts.extend([
            account(2, Bucket::Taxable),
            account(3, Bucket::Traditional),
            PlanAccount {
                stocks_percent: 100.0,
                ..account(4, Bucket::Hsa)
            },
            PlanAccount {
                stocks_percent: 0.0,
                ..account(5, Bucket::Roth)
            },
        ]);
        plan.withdrawal_order.swap(3, 4);
        let annual = plan.monthly_spending.0 * 12;
        let balances = BTreeMap::from([
            (2, Cents(2 * annual)),
            (3, Cents(3 * annual)),
            (4, Cents(3 * annual)),
            (5, Cents(4 * annual)),
        ]);
        let report = drawdown_strategy(
            &plan,
            &balances,
            plan.first_year,
            DrawdownStrategyRequest::default(),
        )
        .unwrap();
        let [current, taxable, traditional, tax_free] = &report.order_comparisons[..] else {
            panic!("expected four withdrawal orders");
        };
        assert_eq!(current.ending_net_worth, tax_free.ending_net_worth);
        assert_eq!(tax_free.ending_net_worth_delta, Cents::ZERO);
        assert_eq!(taxable.id, "taxable_first");
        assert_eq!(traditional.id, "traditional_first");
        assert!(traditional.lifetime_rmds < taxable.lifetime_rmds);
        assert_ne!(traditional.lifetime_taxes, taxable.lifetime_taxes);
        assert_ne!(traditional.lifetime_tax_delta, Cents::ZERO);
        assert_ne!(traditional.ending_net_worth_delta, Cents::ZERO);
        assert_ne!(tax_free.ending_net_worth, taxable.ending_net_worth);
        assert_eq!(report.best_order_id, "plan_current");

        let fixed = &report.spending_comparisons[0];
        let guardrails = &report.spending_comparisons[2];
        assert_ne!(guardrails.lifetime_taxes, fixed.lifetime_taxes);
        assert_ne!(guardrails.lifetime_rmds, fixed.lifetime_rmds);
        assert_ne!(guardrails.ending_net_worth_delta, Cents::ZERO);

        plan.withdrawal_order = Bucket::DEFAULT_ORDER.to_vec();
        let report = drawdown_strategy(
            &plan,
            &balances,
            plan.first_year,
            DrawdownStrategyRequest::default(),
        )
        .unwrap();
        assert_eq!(report.best_order_id, "tax_free_last");
    }

    #[test]
    fn drawdown_best_order_excludes_higher_wealth_with_an_earlier_shortfall() {
        let mut plan = plan();
        plan.years = 5;
        plan.people.truncate(1);
        plan.people[0].birth_year = plan.first_year - 69;
        plan.monthly_spending = Cents(1_500_000);
        plan.accounts = vec![
            PlanAccount {
                stocks_percent: 100.0,
                ..account(1, Bucket::Taxable)
            },
            PlanAccount {
                stocks_percent: 0.0,
                ..account(2, Bucket::Traditional)
            },
        ];
        plan.withdrawal_order.swap(1, 2);
        plan.assumptions.stocks_return_percent = 25.0;
        plan.spending.rule = retirement::SpendingRule::Dynamic;
        plan.spending.floor_percent = 60.0;
        plan.spending.ceiling_percent = 100.0;
        // The pension starts after the shortfall and later rebuilds both portfolios.
        plan.income.push(Stream {
            start: format!("{}-01", plan.first_year + 2),
            ..income(IncomeKind::Pension, plan.monthly_spending.0 * 4)
        });
        let balances = BTreeMap::from([
            (1, Cents(6 * plan.monthly_spending.0)),
            (2, Cents(12 * plan.monthly_spending.0)),
        ]);
        let report = drawdown_strategy(
            &plan,
            &balances,
            plan.first_year,
            DrawdownStrategyRequest::default(),
        )
        .unwrap();
        let current = &report.order_comparisons[0];
        let taxable = &report.order_comparisons[1];
        assert_eq!(current.first_shortfall_year, None);
        assert_eq!(taxable.first_shortfall_year, Some(plan.first_year + 1));
        assert!(taxable.ending_net_worth_delta > Cents::ZERO);
        assert!(taxable.lifetime_irmaa < current.lifetime_irmaa);
        assert_eq!(report.best_order_id, "plan_current");
    }

    #[test]
    fn drawdown_best_rule_excludes_higher_wealth_with_an_earlier_shortfall() {
        let mut plan = healthcare_plan();
        plan.years = 5;
        plan.monthly_spending = Cents(100_000);
        plan.spending.rule = retirement::SpendingRule::Dynamic;
        plan.spending.floor_percent = 60.0;
        plan.spending.ceiling_percent = 100.0;
        plan.income.push(Stream {
            start: format!("{}-01", plan.first_year + 2),
            ..income(IncomeKind::Pension, plan.monthly_spending.0 * 3)
        });
        let annual = plan.monthly_spending.0 * 12;
        let balances = BTreeMap::from([(1, Cents(annual * 15 / 8))]);
        let report = drawdown_strategy(
            &plan,
            &balances,
            plan.first_year,
            DrawdownStrategyRequest::default(),
        )
        .unwrap();
        let fixed = &report.spending_comparisons[0];
        let dynamic = &report.spending_comparisons[3];
        assert_eq!(fixed.first_shortfall_year, Some(plan.first_year + 1));
        assert_eq!(dynamic.first_shortfall_year, None);
        assert!(fixed.ending_net_worth_delta > Cents::ZERO);
        assert!(fixed.min_annual_spending > dynamic.min_annual_spending);
        assert_ne!(fixed.total_spending, dynamic.total_spending);
        assert_eq!(report.best_spending_rule_id, "dynamic");

        let defaults = retirement::project(
            &Plan {
                spending: retirement::Spending {
                    rule: retirement::SpendingRule::Guardrails,
                    ..Default::default()
                },
                ..plan.clone()
            },
            &balances,
        )
        .unwrap();
        let guardrails = &report.spending_comparisons[2];
        assert_eq!(
            guardrails.ending_net_worth,
            defaults.years.last().unwrap().ending_total
        );
        assert_eq!(guardrails.first_shortfall_year, Some(plan.first_year + 1));
    }

    #[test]
    fn drawdown_what_if_uses_the_cockpit_horizon_and_leaves_the_plan_unchanged() {
        let mut plan = ladder_plan();
        plan.years = 8;
        plan.monthly_spending = Cents(100_000);
        let balances = plan
            .accounts
            .iter()
            .map(|a| (a.account_id, Cents(50 * plan.monthly_spending.0)))
            .collect();
        let what_if = WhatIf {
            spending_delta_percent: -10.0,
            retirement_year_shift: 1,
            first_year_market_shock_percent: -20.0,
            extra_roth_conversion_cents: 100_000,
        };
        let saved = plan.clone();
        let expected = project(&plan, &balances, plan.first_year, Some(what_if)).unwrap();
        let neutral = drawdown_strategy(
            &plan,
            &balances,
            plan.first_year,
            DrawdownStrategyRequest::default(),
        )
        .unwrap();
        let adjusted = drawdown_strategy(
            &plan,
            &balances,
            plan.first_year,
            DrawdownStrategyRequest {
                what_if: Some(what_if),
                include_spending_rules: false,
            },
        )
        .unwrap();
        assert_eq!(
            adjusted.order_comparisons[0].ending_net_worth,
            expected.horizon.ending_balance
        );
        assert_eq!(
            adjusted.order_comparisons[0].first_shortfall_year,
            expected.horizon.shortfall_year
        );
        assert_ne!(
            adjusted.order_comparisons[0].total_spending,
            neutral.order_comparisons[0].total_spending
        );
        assert!(adjusted.spending_comparisons.is_empty());
        assert_eq!(
            adjusted.best_spending_rule_id,
            adjusted.baseline_spending_rule
        );
        assert_eq!(plan, saved);
    }

    #[test]
    fn drawdown_rejects_invalid_input_and_unprojectable_amounts() {
        for input in [
            r#"{"unrecognized":true}"#,
            r#"{"include_spending_rules":"yes"}"#,
            r#"{"what_if":{"unrecognized":true}}"#,
            r#"{"what_if":{"extra_roth_conversion_cents":1.25}}"#,
        ] {
            assert!(
                serde_json::from_str::<DrawdownStrategyRequest>(input).is_err(),
                "{input}"
            );
        }
        let mut plan = healthcare_plan();
        let balances = BTreeMap::new();
        for what_if in [
            WhatIf {
                spending_delta_percent: f64::NAN,
                ..WhatIf::default()
            },
            WhatIf {
                retirement_year_shift: 6,
                ..WhatIf::default()
            },
            WhatIf {
                first_year_market_shock_percent: 1.0,
                ..WhatIf::default()
            },
            WhatIf {
                extra_roth_conversion_cents: -1,
                ..WhatIf::default()
            },
        ] {
            let request = DrawdownStrategyRequest {
                what_if: Some(what_if),
                ..Default::default()
            };
            assert!(drawdown_strategy(&plan, &balances, plan.first_year, request).is_err());
        }
        let request = DrawdownStrategyRequest::default();
        assert!(drawdown_strategy(&plan, &balances, 0, request).is_err());
        let huge = BTreeMap::from([(1, Cents(i64::MAX))]);
        assert!(
            drawdown_strategy(&plan, &huge, plan.first_year, request)
                .unwrap_err()
                .contains("too large")
        );
        plan.withdrawal_order[0] = Bucket::Taxable;
        assert!(
            drawdown_strategy(&plan, &balances, plan.first_year, request)
                .unwrap_err()
                .contains("withdrawal order")
        );
    }

    #[test]
    fn drawdown_compares_discretionary_rules_with_both_budgets_and_projects() {
        let mut plan = healthcare_plan();
        plan.monthly_spending = Cents::ZERO;
        let everyday = Cents(100_000);
        let project_cost = Cents(12 * everyday.0);
        let year = plan.first_year + 1;
        plan.two_budgets = Some(retirement::TwoBudgetPlan {
            everyday_monthly: everyday,
            decum_rate_percent: 10.0,
            projects: vec![retirement::PlannedProject {
                year,
                name: "Sample project".into(),
                amount: project_cost,
            }],
            spend_down: false,
        });
        plan.accounts.push(account(2, Bucket::Taxable));
        let balances = BTreeMap::from([(2, Cents(96 * everyday.0))]);
        let expected = retirement::project(&plan, &balances).unwrap();
        let report = drawdown_strategy(
            &plan,
            &balances,
            plan.first_year,
            DrawdownStrategyRequest::default(),
        )
        .unwrap();
        assert_eq!(report.baseline_spending_rule, "guardrails");
        let current = &report.spending_comparisons[2];
        assert!(current.is_current);
        assert_eq!(
            current.ending_net_worth,
            expected.years.last().unwrap().ending_total
        );
        let fixed = &report.spending_comparisons[0];
        assert_eq!(
            fixed.total_spending,
            Cents(3 * 12 * everyday.0 + 2 * 96 * everyday.0 / 10 + project_cost.0)
        );
        assert_ne!(fixed.ending_net_worth, current.ending_net_worth);

        plan.two_budgets.as_mut().unwrap().spend_down = true;
        let report = drawdown_strategy(
            &plan,
            &balances,
            plan.first_year,
            DrawdownStrategyRequest::default(),
        )
        .unwrap();
        assert_eq!(report.baseline_spending_rule, "spend_down");
        assert_eq!(report.spending_comparisons.len(), 5);
        assert!(report.spending_comparisons[0].is_current);
        assert_eq!(
            report.spending_comparisons[0].ending_net_worth_delta,
            Cents::ZERO
        );
        assert_eq!(
            report.spending_comparisons[1].total_spending,
            fixed.total_spending
        );
    }

    #[test]
    fn healthcare_with_zero_stress_matches_the_retirement_projection() {
        let mut plan = healthcare_plan();
        plan.assumptions.inflation_percent = 2.5;
        plan.part_b_monthly = Some(Cents(10_000));
        let balances = BTreeMap::from([(plan.accounts[0].account_id, Cents(300_000))]);
        let baseline = retirement::project(&plan, &balances).unwrap();
        let report = healthcare_preview(
            &plan,
            &balances,
            plan.first_year,
            HealthcareRequest::default(),
        )
        .unwrap();

        assert_eq!(report.total_pre65_bridge_cost, Cents::ZERO);
        assert_eq!(report.recommended_ltc_reserve, Cents::ZERO);
        assert_eq!(report.lifetime_healthcare_delta, Cents::ZERO);
        assert_eq!(report.ending_net_worth_delta, Cents::ZERO);
        assert_eq!(
            report.lifetime_healthcare_and_irmaa,
            baseline
                .years
                .iter()
                .map(|row| row.medicare + row.irmaa)
                .sum()
        );
        assert_eq!(
            report.ending_net_worth,
            baseline.years.last().unwrap().ending_total
        );
        assert_eq!(baseline.runs_short, Some(plan.first_year + 1));
        assert_eq!(report.baseline_first_shortfall_year, baseline.runs_short);
        assert_eq!(report.modeled_first_shortfall_year, baseline.runs_short);
    }

    #[test]
    fn healthcare_bridge_counts_each_living_person_until_age_65() {
        let mut plan = healthcare_plan();
        plan.years = 5;
        plan.people[0].birth_year = plan.first_year - 63;
        plan.people[1].birth_year = plan.first_year - 62;
        plan.assumptions.inflation_percent = 2.0;
        let balances = BTreeMap::from([(plan.accounts[0].account_id, Cents(2_000_000))]);
        let request = HealthcareRequest {
            pre65_annual_per_person: Cents(200_000),
            healthcare_excess_inflation_bps: 300,
            ..Default::default()
        };

        for (through_age, third_year_bridge) in [(None, Cents(231_525)), (Some(63), Cents::ZERO)] {
            plan.people[1].through_age = through_age;
            let report = healthcare_preview(&plan, &balances, plan.dollars_year, request).unwrap();
            assert_eq!(report.years[0].year, plan.first_year);
            assert_eq!(report.years[0].pre65_bridge, Cents(420_000));
            let primary_enrolled = report.years.iter().find(|row| row.age == Some(65)).unwrap();
            assert_eq!(primary_enrolled.pre65_bridge, third_year_bridge);
            assert_eq!(report.years.last().unwrap().pre65_bridge, Cents::ZERO);
            assert_eq!(
                report.total_pre65_bridge_cost,
                Cents(861_000) + third_year_bridge
            );
            assert_eq!(
                report.lifetime_healthcare_delta,
                report.total_pre65_bridge_cost
            );
            assert_eq!(
                report.ending_net_worth_delta,
                -report.total_pre65_bridge_cost
            );
        }
    }

    #[test]
    fn healthcare_excess_inflation_compounds_the_plans_part_b_premium() {
        let mut plan = healthcare_plan();
        plan.assumptions.inflation_percent = 2.0;
        plan.part_b_monthly = Some(Cents(10_000));
        let balances = BTreeMap::from([(plan.accounts[0].account_id, Cents(1_000_000))]);
        let request = HealthcareRequest {
            healthcare_excess_inflation_bps: 300,
            ..Default::default()
        };
        let report = healthcare_preview(&plan, &balances, plan.first_year, request).unwrap();

        // Two premiums at $105.00, $110.25 and $115.76 per month in projected years.
        assert_eq!(report.years[0].medicare_and_irmaa, Cents(252_000));
        assert_eq!(
            report.years.last().unwrap().medicare_and_irmaa,
            Cents(277_824)
        );
        assert_eq!(report.lifetime_healthcare_and_irmaa, Cents(794_424));
        assert_eq!(report.lifetime_healthcare_delta, Cents(45_240));
        assert_eq!(report.ending_net_worth_delta, Cents(-45_240));

        plan.part_b_monthly = None;
        let no_premium = healthcare_preview(&plan, &balances, plan.first_year, request).unwrap();
        assert_eq!(no_premium.lifetime_healthcare_and_irmaa, Cents::ZERO);
    }

    #[test]
    fn healthcare_ltc_shock_draws_cash_and_reserves_the_inflation_adjusted_bills() {
        let mut plan = healthcare_plan();
        plan.years = 6;
        plan.people[0].birth_year = plan.first_year - 70;
        plan.assumptions.inflation_percent = 2.0;
        let balances = BTreeMap::from([(plan.accounts[0].account_id, Cents(1_500_000))]);
        let request = HealthcareRequest {
            healthcare_excess_inflation_bps: 300,
            ltc_start_age: Some(71),
            ltc_years: 2,
            ltc_annual_cost: Cents(1_000_000),
            ..Default::default()
        };
        let preview =
            |plan: &Plan, upcoming| healthcare_preview(plan, &balances, upcoming, request).unwrap();
        let report = preview(&plan, plan.first_year);

        assert_eq!(
            report
                .years
                .iter()
                .map(|row| (row.age, row.ltc_cost.0))
                .collect::<Vec<_>>(),
            [
                (Some(70), 0),
                (Some(71), 1_102_500),
                (Some(72), 1_157_625),
                (Some(73), 0),
                (Some(75), 0)
            ]
        );
        assert_eq!(report.years[1].ending_balance, Cents(397_500));
        assert_eq!(report.lifetime_healthcare_and_irmaa, Cents(2_260_125));
        assert_eq!(report.lifetime_healthcare_delta, Cents(2_260_125));
        assert_eq!(report.ending_net_worth, Cents::ZERO);
        assert_eq!(report.ending_net_worth_delta, Cents(-1_500_000));
        assert_eq!(report.baseline_first_shortfall_year, None);
        assert_eq!(
            report.modeled_first_shortfall_year,
            Some(plan.first_year + 2)
        );
        // The two bills in base-year dollars, dividing by 1.02² and 1.02³.
        assert_eq!(report.recommended_ltc_reserve, Cents(2_150_545));

        let underway = preview(&plan, plan.first_year + 2);
        assert_eq!(underway.recommended_ltc_reserve, Cents(1_090_856));
        assert_eq!(underway.years[0].ltc_cost, Cents(1_157_625));

        plan.people[0].through_age = Some(71);
        let survivor = preview(&plan, plan.first_year);
        assert_eq!(survivor.recommended_ltc_reserve, Cents(1_059_689));
        assert_eq!(survivor.modeled_first_shortfall_year, None);
        assert_eq!(survivor.years[2].age, None);
        assert_eq!(survivor.years[2].ltc_cost, Cents::ZERO);
    }

    #[test]
    fn healthcare_withdrawals_feed_tax_and_the_two_year_irmaa_lookback() {
        let mut plan = healthcare_plan();
        plan.people.truncate(1);
        plan.people[0].birth_year = plan.first_year - 65;
        plan.accounts.push(account(2, Bucket::Traditional));
        plan.state = Some("OR".into());
        let balances = BTreeMap::from([(plan.accounts[1].account_id, Cents(30_000_000))]);
        let request = HealthcareRequest {
            ltc_start_age: Some(65),
            ltc_years: 1,
            ltc_annual_cost: Cents(15_000_000),
            ..Default::default()
        };
        let report = healthcare_preview(&plan, &balances, plan.first_year, request).unwrap();
        let last = report.years.last().unwrap();

        assert_eq!(report.years[0].medicare_and_irmaa, Cents::ZERO);
        assert_eq!(report.years[1].medicare_and_irmaa, Cents::ZERO);
        assert_eq!(last.age, Some(67));
        assert!(last.medicare_and_irmaa > Cents::ZERO);
        assert_eq!(
            report.lifetime_healthcare_delta,
            request.ltc_annual_cost + last.medicare_and_irmaa
        );
        assert!(-report.ending_net_worth_delta > report.lifetime_healthcare_delta);
    }

    #[test]
    fn healthcare_rejects_invalid_requests_and_unrepresentable_costs() {
        use serde_json::{from_value, json};

        let mut plan = healthcare_plan();
        let valid = json!({
            "pre65_annual_per_person": "250000.00",
            "healthcare_excess_inflation_bps": 600,
            "ltc_start_age": 100,
            "ltc_years": 10,
            "ltc_annual_cost": "500000.00"
        });
        let preview = |plan: &Plan, request| {
            healthcare_preview(plan, &BTreeMap::new(), plan.first_year, request)
        };
        let report = preview(&plan, from_value(valid.clone()).unwrap()).unwrap();
        assert_eq!(report.recommended_ltc_reserve, Cents::ZERO);

        for (key, bad) in [
            ("pre65_annual_per_person", json!("-0.01")),
            ("pre65_annual_per_person", json!("250000.01")),
            ("healthcare_excess_inflation_bps", json!(-1)),
            ("healthcare_excess_inflation_bps", json!(601)),
            ("ltc_start_age", json!(null)),
            ("ltc_start_age", json!(64)),
            ("ltc_start_age", json!(101)),
            ("ltc_years", json!(11)),
            ("ltc_annual_cost", json!("-0.01")),
            ("ltc_annual_cost", json!("500000.01")),
        ] {
            let mut invalid = valid.clone();
            invalid[key] = bad;
            assert!(
                preview(&plan, from_value(invalid).unwrap()).is_err(),
                "{key}"
            );
        }
        for (key, bad) in [
            ("unknown", json!(true)),
            ("pre65_annual_per_person", json!(1.25)),
            ("healthcare_excess_inflation_bps", json!(2.5)),
            ("ltc_years", json!(-1)),
        ] {
            let mut invalid = valid.clone();
            invalid[key] = bad;
            assert!(from_value::<HealthcareRequest>(invalid).is_err(), "{key}");
        }

        plan.dollars_year = 1900;
        plan.assumptions.inflation_percent = 30.0;
        let request = HealthcareRequest {
            ltc_start_age: Some((plan.first_year - plan.people[0].birth_year) as u32),
            ..from_value(valid).unwrap()
        };
        assert!(
            preview(&plan, request)
                .unwrap_err()
                .contains("too large to project")
        );
    }

    fn claiming_plan() -> Plan {
        let mut p = plan();
        p.years = 25;
        p.people.truncate(1);
        p.people[0].birth_year = 1965;
        p.accounts = vec![account(1, Bucket::Cash)];
        p.income = vec![Stream {
            start: "2032-01".into(),
            ..income(IncomeKind::SocialSecurity, 300_000)
        }];
        p
    }

    #[test]
    fn checkin_packet_prints_the_baseline_without_social_security_and_escapes_names() {
        let mut plan = claiming_plan();
        plan.monthly_spending = plan.income.remove(0).monthly;
        plan.name = "Plan <script> & \" ' https://example.invalid".into();
        plan.accounts[0].name = "Cash <script> & \" ' http://example.invalid".into();
        let balances = BTreeMap::from([(plan.accounts[0].account_id, plan.monthly_spending)]);
        let date = format!("{}-01-01", plan.dollars_year);
        let packet = checkin_packet(
            &plan,
            &balances,
            &BTreeMap::new(),
            plan.first_year,
            &date,
            CheckInRequest::default(),
            CheckInSnapshots::default(),
        )
        .unwrap();

        assert_eq!(
            packet.title,
            format!("Annual Retirement Check-In · {}", plan.first_year)
        );
        assert_eq!(packet.generated_date, date);
        assert!(packet.html.starts_with("<!doctype html>"));
        assert!(packet.html.contains("@media print"));
        assert!(packet.html.contains("tabular-nums"));
        for heading in [
            "Monthly Paycheck & Funding Waterfall",
            "Guardrails Status",
            "Roth Conversion Ladder Summary",
            "Sequence-of-Returns Stress-Test",
            "Social Security Claiming Comparison",
        ] {
            assert!(packet.markdown.contains(&format!("## {heading}")));
            assert!(
                packet
                    .html
                    .contains(&format!("<h2>{}</h2>", heading.replace('&', "&amp;")))
            );
        }
        assert!(!packet.markdown.contains("Healthcare & LTC Cushion"));
        assert!(!packet.markdown.contains("Withdrawal & Spending Strategy"));
        assert!(!packet.markdown.contains("Giving & Tax-Bracket Headroom"));
        for text in [&packet.markdown, &packet.html] {
            assert!(text.contains("No Social Security streams are configured."));
            assert!(text.contains("1966 Stagflation"));
            assert!(!text.contains("<script"));
        }
        for label in [
            "Plan &lt;script&gt; &amp; &quot; &#39; https&#58;//example.invalid",
            "Cash &lt;script&gt; &amp; &quot; &#39; http&#58;//example.invalid",
        ] {
            assert!(packet.html.contains(label));
        }
        assert!(!packet.html.contains("https://"));
        assert!(!packet.html.contains("http://"));
    }

    #[test]
    fn checkin_packet_uses_the_selected_previews_and_includes_claiming_strategies() {
        let mut plan = claiming_plan();
        plan.name =
            r#"Sample </p><script>alert(1)</script><a href="https://example.invalid">link</a>"#
                .into();
        plan.monthly_spending = plan.income[0].monthly;
        plan.accounts = ladder_plan().accounts;
        let balance = Cents(plan.monthly_spending.0 * 12 * i64::from(plan.years));
        let balances = plan
            .accounts
            .iter()
            .map(|a| (a.account_id, balance))
            .collect();
        let birth_months = BTreeMap::from([(plan.people[0].id.clone(), 1)]);
        let request = CheckInRequest {
            overrides: Some(WhatIf {
                spending_delta_percent: 10.0,
                ..Default::default()
            }),
            roth_ladder: Some(RothLadderRequest {
                start_year: plan.first_year,
                end_year: plan.first_year,
                strategy: RothLadderStrategy::FixedAnnual {
                    annual_cap: plan.monthly_spending,
                },
            }),
            stress_test: Some(StressRequest {
                scenario: StressScenario::Custom {
                    year1_return_bps: -2500,
                    year2_return_bps: -1200,
                    inflation_spike_bps: 400,
                },
                guardrail_spending_cut_bps: Some(800),
            }),
            ss_claiming: Some(ClaimingRequest {
                primary_claim_age: 69,
                spouse_claim_age: None,
            }),
            healthcare: Some(HealthcareRequest {
                pre65_annual_per_person: plan.monthly_spending,
                healthcare_excess_inflation_bps: 250,
                ltc_start_age: Some(75),
                ltc_years: 2,
                ltc_annual_cost: plan.monthly_spending,
            }),
            drawdown: Some(DrawdownStrategyRequest {
                what_if: Some(WhatIf {
                    spending_delta_percent: -10.0,
                    ..Default::default()
                }),
                ..Default::default()
            }),
            rebalance: None,
            giving: Some(GivingCapGainsRequest {
                annual_giving: plan.monthly_spending,
                extra_ltcg_harvest: plan.monthly_spending,
                bunch_years: 2,
                ..Default::default()
            }),
            harvest: None,
            legacy: None,
            rmd_schedule: None,
            survivor: None,
            calendar: None,
        };
        let healthcare = healthcare_preview(
            &plan,
            &balances,
            plan.first_year,
            request.healthcare.unwrap(),
        )
        .unwrap();
        let forecast = project(&plan, &balances, plan.first_year, request.overrides).unwrap();
        let target = forecast
            .paycheck
            .lines
            .iter()
            .find(|line| line.id == "target")
            .unwrap();
        let claiming = ss_claiming(&plan, &balances, &birth_months, request.ss_claiming).unwrap();
        let age_70 = claiming
            .strategies
            .iter()
            .find(|strategy| strategy.id == "age_70")
            .unwrap();
        let packet = checkin_packet(
            &plan,
            &balances,
            &birth_months,
            plan.first_year,
            &format!("{}-01-01", plan.dollars_year),
            request,
            CheckInSnapshots::default(),
        )
        .unwrap();

        assert!(packet.markdown.contains(&format!(
            "| Spending target | ${} | ${} |",
            target.monthly, target.annual
        )));
        assert!(packet.markdown.contains(&format!(
            "| Age 70 | 70 / — | ${} | ${} |",
            age_70.lifetime_after_tax_ss, age_70.ending_net_worth
        )));
        assert!(packet.markdown.contains("## Healthcare & LTC Cushion"));
        assert!(packet.markdown.contains("## Giving & Tax-Bracket Headroom"));
        assert!(packet.markdown.contains("| DAF bunching |"));
        assert!(
            packet
                .markdown
                .contains(&format!("Harvest ${}", plan.monthly_spending))
        );
        assert!(
            packet
                .html
                .contains("<h2>Giving &amp; Tax-Bracket Headroom</h2>")
        );
        assert!(
            packet
                .markdown
                .contains("## Withdrawal & Spending Strategy")
        );
        assert!(
            packet
                .markdown
                .contains("Drawdown what-if · Spending -10.0%")
        );
        assert!(packet.markdown.contains("| Traditional first"));
        assert!(packet.markdown.contains("| Vanguard Dynamic Spending"));
        assert!(
            packet
                .html
                .contains("<h2>Withdrawal &amp; Spending Strategy</h2>")
        );
        assert!(
            packet
                .html
                .contains("<h2>Healthcare &amp; LTC Cushion</h2>")
        );
        assert!(packet.markdown.contains(&format!(
            "| Recommended LTC reserve | ${} |",
            healthcare.recommended_ltc_reserve
        )));
        assert!(
            packet
                .html
                .contains("&lt;script&gt;alert(1)&lt;/script&gt;")
        );
        assert!(packet.html.contains("https&#58;//example.invalid"));
        assert!(!packet.html.contains("<script"));
        assert!(!packet.html.contains("<a "));
        assert!(!packet.html.contains("https://"));
        for text in [&packet.markdown, &packet.html] {
            assert!(text.contains("Fixed annual conversion"));
            assert!(text.contains("Stock returns -25.00% in year 1 and -12.00% in year 2"));
            assert!(text.contains("Temporary spending cut setting 8.00%"));
            assert!(text.contains("Excess healthcare inflation 2.50 percentage points"));
            for label in ["Age 62", "FRA (67)", "Age 70", "Custom", "69 / —"] {
                assert!(text.contains(label));
            }
        }
    }

    #[test]
    fn claiming_compares_ssa_rates_and_cumulative_breakeven_with_the_saved_plan() {
        let plan = claiming_plan();
        let saved = plan.clone();
        let report = ss_claiming(
            &plan,
            &BTreeMap::new(),
            &BTreeMap::from([("a".into(), 1)]),
            Some(ClaimingRequest {
                primary_claim_age: 65,
                spouse_claim_age: None,
            }),
        )
        .unwrap();

        assert!(report.has_social_security);
        assert_eq!(report.baseline_primary_age, Some(67));
        assert_eq!(report.baseline_spouse_age, None);
        let baseline = report.baseline.unwrap();
        assert_eq!(baseline.lifetime_gross_ss, Cents(72_000_000));
        assert_eq!(baseline.first_full_year_benefit, Cents(3_600_000));
        assert_eq!(
            report
                .strategies
                .iter()
                .map(|s| (s.id, s.first_full_year_benefit.0, s.breakeven_age_vs_62))
                .collect::<Vec<_>>(),
            [
                ("age_62", 2_520_000, None),
                ("fra_67", 3_600_000, Some(78)),
                ("age_70", 4_464_000, Some(80)),
                ("custom", 3_120_000, Some(77)),
            ]
        );
        let delayed = &report.strategies[2];
        assert_eq!(delayed.lifetime_gross_ss, Cents(75_888_000));
        assert_eq!(delayed.lifetime_after_tax_ss, delayed.lifetime_gross_ss);
        assert_eq!(delayed.survivor_annual_ss, None);
        assert_eq!(delayed.ending_net_worth_delta, Cents(3_888_000));
        assert_eq!(plan, saved);
    }

    #[test]
    fn claiming_uses_birth_month_and_preserves_separate_payment_periods() {
        let mut plan = claiming_plan();
        // Born in October, the saved January start is 21 months before FRA.
        plan.income[0].monthly = Cents(318_000);
        plan.income[0].start = "2031-01".into();
        plan.income[0].end = Some("2031-12".into());
        plan.income.push(Stream {
            id: "second".into(),
            monthly: Cents(159_000),
            start: "2032-07".into(),
            end: Some("2033-06".into()),
            ..plan.income[0].clone()
        });
        let report = ss_claiming(
            &plan,
            &BTreeMap::new(),
            &BTreeMap::from([("a".into(), 10)]),
            None,
        )
        .unwrap();
        assert_eq!(report.baseline_primary_age, Some(65));
        assert!(!report.uses_estimated_claim_dates);
        let fra = &report.strategies[1];
        assert_eq!(fra.lifetime_gross_ss, Cents(6_480_000));
        assert_eq!(fra.first_full_year_benefit, Cents::ZERO);

        let report = ss_claiming(&plan, &BTreeMap::new(), &BTreeMap::new(), None).unwrap();
        assert!(report.uses_estimated_claim_dates);
        assert_eq!(report.baseline_primary_age, Some(66));
    }

    #[test]
    fn claiming_preserves_the_larger_survivor_benefit_and_can_keep_the_spouses_saved_age() {
        let mut plan = claiming_plan();
        plan.years = 20;
        plan.people[0].through_age = Some(75);
        plan.people.push(retirement::Person {
            id: "b".into(),
            name: "B".into(),
            birth_year: 1966,
            through_age: None,
        });
        plan.income.push(Stream {
            id: "ss-b".into(),
            owner: "b".into(),
            start: "2033-01".into(),
            ..income(IncomeKind::SocialSecurity, 240_000)
        });
        let report = ss_claiming(
            &plan,
            &BTreeMap::new(),
            &BTreeMap::from([("a".into(), 1), ("b".into(), 1)]),
            Some(ClaimingRequest {
                primary_claim_age: 70,
                spouse_claim_age: None,
            }),
        )
        .unwrap();
        assert_eq!(report.baseline_spouse_age, Some(67));
        assert_eq!(
            report.baseline.unwrap().survivor_annual_ss,
            Some(Cents(3_600_000))
        );
        assert_eq!(
            report.strategies[0].survivor_annual_ss,
            Some(Cents(2_520_000))
        );
        assert_eq!(report.strategies[0].lifetime_gross_ss, Cents(76_608_000));
        assert_eq!(report.strategies[2].lifetime_gross_ss, Cents(71_424_000));
        assert_eq!(report.strategies[2].breakeven_age_vs_62, None);
        let custom = &report.strategies[3];
        assert_eq!(custom.spouse_age, Some(67));
        assert_eq!(custom.survivor_annual_ss, Some(Cents(4_464_000)));
        assert_eq!(custom.lifetime_gross_ss, Cents(76_608_000));
        assert_eq!(custom.breakeven_age_vs_62, Some(81));
    }

    #[test]
    fn claiming_accounts_for_income_tax_and_the_irmaa_lookback() {
        let mut plan = claiming_plan();
        plan.years = 9;
        plan.state = Some("MT".into());
        plan.income.push(income(IncomeKind::Pension, 900_000));
        let balances = BTreeMap::new();
        let report = ss_claiming(&plan, &balances, &BTreeMap::new(), None).unwrap();
        let early = &report.strategies[0];

        let baseline = retirement::project(&plan, &balances).unwrap();
        plan.income[0].start = "2027-01".into();
        plan.income[0].monthly = Cents(210_000);
        let age_62 = retirement::project(&plan, &balances).unwrap();
        plan.income.remove(0);
        let pension_only = retirement::project(&plan, &balances).unwrap();
        let early_irmaa: Cents = age_62.years.iter().map(|y| y.irmaa).sum();
        let saved_irmaa: Cents = baseline.years.iter().map(|y| y.irmaa).sum();

        assert!(early_irmaa > saved_irmaa);
        assert!(
            age_62.years.last().unwrap().state_tax > pension_only.years.last().unwrap().state_tax
        );
        assert_eq!(
            early.lifetime_tax_and_irmaa_delta,
            age_62.lifetime_tax - baseline.lifetime_tax + early_irmaa - saved_irmaa
        );
        assert_eq!(
            early.lifetime_after_tax_ss,
            early.lifetime_gross_ss - (age_62.lifetime_tax - pension_only.lifetime_tax)
        );
        assert!(early.lifetime_after_tax_ss < early.lifetime_gross_ss);
    }

    #[test]
    fn claiming_validates_ages_and_reports_when_no_social_security_is_scheduled() {
        let mut plan = claiming_plan();
        let balances = BTreeMap::new();
        let birth_months = BTreeMap::new();
        for (primary_claim_age, spouse_claim_age, message) in [
            (61, None, "between 62 and 70"),
            (71, None, "between 62 and 70"),
            (67, Some(71), "between 62 and 70"),
            (67, Some(65), "joint plan"),
        ] {
            let request = ClaimingRequest {
                primary_claim_age,
                spouse_claim_age,
            };
            assert!(
                ss_claiming(&plan, &balances, &birth_months, Some(request))
                    .unwrap_err()
                    .contains(message)
            );
        }
        plan.income[0].start = "2000-01".into();
        let report = ss_claiming(&plan, &balances, &birth_months, None).unwrap();
        assert_eq!(report.baseline_primary_age, Some(62));
        assert!(report.uses_estimated_claim_dates);

        plan.income[0].kind = IncomeKind::Pension;
        let report = ss_claiming(&plan, &balances, &birth_months, None).unwrap();
        assert!(!report.has_social_security);
        assert_eq!(report.baseline_primary_age, None);
        assert_eq!(report.baseline_spouse_age, None);
        assert!(report.baseline.is_none());
        assert!(report.strategies.is_empty());
    }

    #[test]
    fn claiming_returns_an_error_when_the_rescaled_benefit_overflows() {
        let mut plan = claiming_plan();
        plan.first_year = 2026;
        plan.years = 1;
        plan.income[0].monthly = Cents(i64::MAX);
        let error = ss_claiming(&plan, &BTreeMap::new(), &BTreeMap::new(), None).unwrap_err();
        assert!(error.contains("too large"));
    }

    fn custom_stress(
        year1_return_bps: i32,
        year2_return_bps: i32,
        inflation_spike_bps: i32,
    ) -> StressRequest {
        StressRequest {
            scenario: StressScenario::Custom {
                year1_return_bps,
                year2_return_bps,
                inflation_spike_bps,
            },
            guardrail_spending_cut_bps: None,
        }
    }

    #[test]
    fn gfc_shock_starts_at_retirement_and_returns_to_plan_assumptions() {
        let mut p = plan();
        p.years = 6;
        p.assumptions.stocks_return_percent = 6.0;
        p.accounts = vec![account(1, Bucket::Taxable)];
        let balances = BTreeMap::from([(1, Cents(100_000))]);
        let report = stress_test(
            &p,
            &balances,
            2026,
            StressRequest {
                scenario: StressScenario::Gfc2008 {},
                guardrail_spending_cut_bps: None,
            },
        )
        .unwrap();

        assert_eq!(report.start_year, 2027);
        assert_eq!(report.years[0].ending_portfolio_balance, Cents(63_000));
        assert_eq!(report.years[0].portfolio_return_percent, -37.0);
        assert_eq!(
            report
                .years
                .iter()
                .map(|y| y.stock_return_percent)
                .collect::<Vec<_>>(),
            [-37.0, 5.0, 10.0, 15.0, 6.0, 6.0]
        );
        assert_eq!(report.stressed.worst_drawdown_percent, 37.0);
        assert_eq!(report.stressed.first_shortfall_year, None);
        assert_eq!(report.stressed.funded_years, 6);
        assert_eq!(report.baseline.ending_net_worth, Cents(141_852));
        assert_eq!(report.stressed.ending_net_worth, Cents(94_023));
        assert_eq!(report.ending_net_worth_delta, Cents(-47_829));
    }

    #[test]
    fn stagflation_and_dotcom_use_distinct_paths_starting_next_year_for_a_retiree() {
        let mut p = plan();
        p.years = 7;
        p.assumptions.inflation_percent = 2.0;
        p.accounts = vec![account(1, Bucket::Taxable)];
        let balances = BTreeMap::from([(1, Cents(200_000))]);
        for (scenario, expected_stocks, expected_inflation, first_close) in [
            (
                StressScenario::Stagflation1966 {},
                [-12.0, -8.0, 1.0, -5.0, 4.0],
                [6.0, 8.0, 8.0, 6.0, 4.0],
                176_000,
            ),
            (
                StressScenario::Dotcom2000 {},
                [-10.0, -15.0, -22.0, 14.0, 8.0],
                [2.0; 5],
                180_000,
            ),
        ] {
            let report = stress_test(
                &p,
                &balances,
                2029,
                StressRequest {
                    scenario,
                    guardrail_spending_cut_bps: None,
                },
            )
            .unwrap();
            assert_eq!(report.start_year, 2029);
            assert_eq!(report.horizon_years, 5);
            assert_eq!(report.years[0].ending_portfolio_balance, Cents(first_close));
            assert_eq!(report.years[0].ages, [75, 73]);
            assert_eq!(
                report
                    .years
                    .iter()
                    .map(|y| y.stock_return_percent)
                    .collect::<Vec<_>>(),
                expected_stocks
            );
            assert_eq!(
                report
                    .years
                    .iter()
                    .map(|y| y.inflation_percent)
                    .collect::<Vec<_>>(),
                expected_inflation
            );
        }
    }

    #[test]
    fn custom_inflation_compounds_and_equity_shocks_leave_cash_rates_alone() {
        let mut p = plan();
        p.accounts = vec![account(1, Bucket::Cash)];
        p.monthly_spending = Cents(10_000);
        p.assumptions.inflation_percent = 2.0;
        let report = stress_test(
            &p,
            &BTreeMap::from([(1, Cents(1_000_000))]),
            2027,
            custom_stress(-1234, 3000, 500),
        )
        .unwrap();

        assert_eq!(report.years[0].stock_return_percent, -12.34);
        assert_eq!(report.years[1].stock_return_percent, 30.0);
        assert!(
            report
                .years
                .iter()
                .all(|y| y.portfolio_return_percent == 0.0)
        );
        assert_eq!(
            report
                .years
                .iter()
                .map(|y| y.inflation_percent)
                .collect::<Vec<_>>(),
            [7.0, 7.0, 2.0]
        );
        assert_eq!(report.years[0].planned_net_spendable, Cents(122_400));
        assert_eq!(
            report
                .years
                .iter()
                .map(|y| y.stressed_net_spendable)
                .collect::<Vec<_>>(),
            [Cents(128_400), Cents(137_388), Cents(140_136)]
        );
        assert_eq!(report.ending_net_worth_delta, Cents(-31_331));
    }

    #[test]
    fn a_temporary_cut_after_a_loss_can_keep_the_full_horizon_funded() {
        let mut p = plan();
        p.monthly_spending = Cents(1_000);
        p.accounts = vec![account(1, Bucket::Taxable)];
        p.income = vec![Stream {
            start: "2029-01".into(),
            ..income(IncomeKind::Pension, 900)
        }];
        let balances = BTreeMap::from([(1, Cents(40_000))]);
        let request = custom_stress(-6000, 0, 0);
        let before = p.clone();
        let unprotected = stress_test(&p, &balances, 2027, request).unwrap();
        let protected = stress_test(
            &p,
            &balances,
            2027,
            StressRequest {
                guardrail_spending_cut_bps: Some(2500),
                ..request
            },
        )
        .unwrap();

        assert_eq!(unprotected.baseline.first_shortfall_year, None);
        assert_eq!(unprotected.stressed.first_shortfall_year, Some(2028));
        assert_eq!(unprotected.stressed.funded_years, 1);
        assert_eq!(unprotected.years[1].stressed_net_spendable, Cents(11_200));
        assert_eq!(protected.stressed.first_shortfall_year, None);
        assert_eq!(protected.stressed.funded_years, 3);
        assert_eq!(protected.stressed.ending_net_worth, Cents(1_000));
        assert_eq!(protected.max_guardrail_cut_annual, Cents(3_000));
        assert_eq!(protected.years[0].guardrail_spending_cut, Cents::ZERO);
        assert_eq!(protected.years[1].stressed_net_spendable, Cents(9_000));
        assert_eq!(protected.years[2].guardrail_spending_cut, Cents::ZERO);
        assert_eq!(protected.years[2].stressed_net_spendable, Cents(12_000));
        assert_eq!(p, before);
    }

    #[test]
    fn a_two_budget_cut_protects_everyday_and_projects_with_or_without_spend_down() {
        let mut p = plan();
        p.accounts = vec![account(1, Bucket::Taxable)];
        p.spending.adjust_percent = 0.0;
        let balances = BTreeMap::from([(1, Cents(1_500_000))]);
        let request = StressRequest {
            guardrail_spending_cut_bps: Some(2500),
            ..custom_stress(-6000, 0, 0)
        };
        for (spend_down, cut, paycheck) in [(false, 27_500, 242_500), (true, 10_000, 190_000)] {
            p.two_budgets = Some(retirement::TwoBudgetPlan {
                everyday_monthly: Cents(10_000),
                decum_rate_percent: 10.0,
                projects: vec![retirement::PlannedProject {
                    year: 2028,
                    name: "Project".into(),
                    amount: Cents(40_000),
                }],
                spend_down,
            });
            let report = stress_test(&p, &balances, 2027, request).unwrap();
            assert_eq!(report.years[1].guardrail_spending_cut, Cents(cut));
            assert_eq!(report.years[1].stressed_net_spendable, Cents(paycheck));
            assert_eq!(report.years[2].guardrail_spending_cut, Cents::ZERO);
        }
    }

    #[test]
    fn runway_uses_cash_and_taxable_but_excludes_retirement_balances() {
        let mut p = plan();
        p.accounts = vec![
            account(1, Bucket::Cash),
            account(2, Bucket::Taxable),
            account(3, Bucket::Roth),
        ];
        p.monthly_spending = Cents(10_000);
        let balances =
            BTreeMap::from([(1, Cents(60_000)), (2, Cents(120_000)), (3, Cents(500_000))]);
        let report = stress_test(&p, &balances, 2027, custom_stress(-5000, 0, 0)).unwrap();
        assert_eq!(report.baseline.cash_buffer_runway_years, Some(1.5));
        assert_eq!(report.stressed.cash_buffer_runway_years, Some(1.5));
        assert_eq!(report.stressed.funded_years, 3);
    }

    #[test]
    fn zero_balances_distinguish_a_first_year_shortfall_from_no_draw() {
        let mut p = plan();
        p.accounts = vec![account(1, Bucket::Cash)];
        p.monthly_spending = Cents(1_000);
        let request = custom_stress(-6000, 0, 0);
        let report = stress_test(&p, &BTreeMap::new(), 2027, request).unwrap();
        assert_eq!(report.stressed.cash_buffer_runway_years, Some(0.0));
        assert_eq!(report.stressed.worst_drawdown_percent, 0.0);
        assert_eq!(report.stressed.first_shortfall_year, Some(2027));
        assert_eq!(report.stressed.funded_years, 0);
        assert_eq!(report.years[0].stressed_net_spendable, Cents::ZERO);

        p.monthly_spending = Cents::ZERO;
        let report = stress_test(&p, &BTreeMap::new(), 2027, request).unwrap();
        assert_eq!(report.stressed.cash_buffer_runway_years, None);
        assert_eq!(report.stressed.first_shortfall_year, None);
        assert_eq!(report.stressed.funded_years, 3);
    }

    #[test]
    fn a_neutral_shock_matches_the_saved_tax_and_rmd_projection() {
        let mut p = ladder_plan();
        p.income = vec![income(IncomeKind::Pension, 600_000)];
        p.monthly_spending = Cents(800_000);
        p.part_b_monthly = Some(Cents(20_000));
        p.state = Some("VA".into());
        p.state_tax_override_bps = Some(450);
        p.roth_conversions.push(Conversion {
            year: 2027,
            amount: Cents(5_000_000),
        });
        let balances = BTreeMap::from([(1, Cents(2_000_000)), (2, Cents(50_000_000))]);
        let existing = retirement::project(&p, &balances).unwrap();
        let report = stress_test(&p, &balances, 2027, custom_stress(0, 0, 0)).unwrap();
        assert!(existing.years[0].rmd.0 > 0);
        assert!(existing.years[0].federal_tax.0 > 0);
        assert!(existing.years[0].state_tax.0 > 0);
        assert!(existing.years[0].medicare.0 > 0);
        for (existing, preview) in existing.years.iter().zip(&report.years) {
            assert_eq!(preview.ending_portfolio_balance, existing.ending_total);
            assert_eq!(preview.planned_net_spendable, existing.net_spendable());
            assert_eq!(preview.stressed_net_spendable, existing.net_spendable());
        }
        assert_eq!(report.ending_net_worth_delta, Cents::ZERO);
    }

    #[test]
    fn stress_requests_validate_each_rate_and_reject_unknown_fields() {
        let mut p = plan();
        p.accounts = vec![account(1, Bucket::Cash)];
        for (request, field) in [
            (custom_stress(-6001, 0, 0), "year 1 stock return"),
            (custom_stress(3001, 0, 0), "year 1 stock return"),
            (custom_stress(0, -6001, 0), "year 2 stock return"),
            (custom_stress(0, 3001, 0), "year 2 stock return"),
            (custom_stress(0, 0, -1), "Added inflation"),
            (custom_stress(0, 0, 1201), "Added inflation"),
            (
                StressRequest {
                    guardrail_spending_cut_bps: Some(-1),
                    ..custom_stress(0, 0, 0)
                },
                "temporary spending cut",
            ),
            (
                StressRequest {
                    guardrail_spending_cut_bps: Some(2501),
                    ..custom_stress(0, 0, 0)
                },
                "temporary spending cut",
            ),
        ] {
            let error = stress_test(&p, &BTreeMap::new(), 2027, request).unwrap_err();
            assert!(error.contains(field), "{error}");
        }
        let request: StressRequest = serde_json::from_value(serde_json::json!({
            "scenario": { "preset": "custom", "year1_return_bps": -6000, "year2_return_bps": 3000,
                          "inflation_spike_bps": 1200 }
        }))
        .unwrap();
        assert!(stress_test(&p, &BTreeMap::new(), 2027, request).is_ok());
        assert!(
            serde_json::from_value::<StressRequest>(serde_json::json!({
                "scenario": { "preset": "gfc_2008", "year1_return_bps": -4200 }
            }))
            .is_err()
        );
    }

    #[test]
    fn stress_preview_reports_a_clear_error_for_amounts_that_cannot_fit() {
        let mut p = plan();
        p.accounts = vec![account(1, Bucket::Cash), account(2, Bucket::Cash)];
        let request = StressRequest {
            scenario: StressScenario::Stagflation1966 {},
            guardrail_spending_cut_bps: Some(2500),
        };
        let huge = BTreeMap::from([(1, Cents(i64::MAX)), (2, Cents(1))]);
        let error = stress_test(&p, &huge, 2027, request).unwrap_err();
        assert!(error.contains("too large"), "{error}");

        p.monthly_spending = Cents(i64::MAX);
        let error = stress_test(&p, &BTreeMap::new(), 2027, request).unwrap_err();
        assert!(error.contains("too large"), "{error}");
    }

    fn account(account_id: i64, bucket: Bucket) -> PlanAccount {
        PlanAccount {
            account_id,
            name: format!("Account {account_id}"),
            owner: "a".into(),
            bucket,
            stocks_percent: 100.0,
            gain_percent: None,
            inherited: false,
        }
    }

    fn income(kind: IncomeKind, monthly: i64) -> Stream {
        Stream {
            id: format!("{kind:?}"),
            name: format!("{kind:?}"),
            kind,
            owner: "a".into(),
            monthly: Cents(monthly),
            start: "2026-01".into(),
            end: None,
            cola: false,
            earns_percent: None,
            already_paying: None,
        }
    }

    fn ladder_plan() -> Plan {
        let mut p = plan();
        p.accounts = vec![
            account(1, Bucket::Cash),
            account(2, Bucket::Traditional),
            account(3, Bucket::Roth),
        ];
        p
    }

    fn ladder_preview(
        plan: &Plan,
        balances: &BTreeMap<i64, Cents>,
        years: std::ops::RangeInclusive<i32>,
        strategy: RothLadderStrategy,
    ) -> RothLadderReport {
        roth_ladder(
            plan,
            balances,
            2027,
            Some(RothLadderRequest {
                start_year: *years.start(),
                end_year: *years.end(),
                strategy,
            }),
        )
        .unwrap()
    }

    #[test]
    fn ladder_fills_the_chosen_bracket_to_the_cent_for_single_and_joint_filers() {
        for (people, pension, room) in [(1, 250_000, 3_650_000), (2, 500_000, 7_300_000)] {
            let mut p = ladder_plan();
            p.people.truncate(people);
            for person in &mut p.people {
                person.birth_year = 1965;
            }
            p.income = vec![income(IncomeKind::Pension, pension)];
            let balances = BTreeMap::from([(1, Cents(10_000_000)), (2, Cents(50_000_000))]);
            let original = p.clone();

            let report = ladder_preview(
                &p,
                &balances,
                2027..=2027,
                RothLadderStrategy::FillBracket {
                    target_bracket_percent: 12,
                    respect_irmaa_cliff: false,
                },
            );

            assert_eq!(report.years.len(), 3);
            assert_eq!(report.total_converted, Cents(room));
            assert_eq!(report.years[0].baseline.federal_headroom, Some(Cents(room)));
            assert_eq!(report.years[0].ladder.federal_headroom, Some(Cents::ZERO));
            assert_eq!(report.years[0].ladder.marginal_federal_rate, 12);
            assert_eq!(report.years[0].ladder.irmaa_headroom, None);
            assert_eq!(report.years[1].planned_conversion, Cents::ZERO);
            assert_eq!(p, original);
        }
    }

    #[test]
    fn ladder_respects_medicare_enrollment_two_years_later_and_income_year_filing() {
        for (people, pension, room) in [(1, 900_000, 100_000), (2, 1_800_000, 200_000)] {
            let mut p = ladder_plan();
            p.people.truncate(people);
            p.people[0].birth_year = 1964;
            if people == 2 {
                p.people[1].through_age = Some(71);
            }
            p.income = vec![income(IncomeKind::Pension, pension)];
            let balances = BTreeMap::from([(1, Cents(20_000_000)), (2, Cents(50_000_000))]);
            let preview = |strategy| ladder_preview(&p, &balances, 2027..=2027, strategy);
            for strategy in [
                RothLadderStrategy::StayBelowIrmaa,
                RothLadderStrategy::FillBracket {
                    target_bracket_percent: 24,
                    respect_irmaa_cliff: true,
                },
            ] {
                let report = preview(strategy);
                assert_eq!(report.total_converted, Cents(room));
                assert_eq!(report.years[0].irmaa_premium_year, Some(2029));
                assert_eq!(report.years[0].baseline.irmaa_headroom, Some(Cents(room)));
                assert_eq!(report.years[0].ladder.irmaa_headroom, Some(Cents::ZERO));
                assert_eq!(report.lifetime_irmaa_delta, Cents::ZERO);
                assert_eq!(report.years[0].joint, people == 2);
                assert!(!report.years[1].joint);
            }

            let uncapped = preview(RothLadderStrategy::FillBracket {
                target_bracket_percent: 24,
                respect_irmaa_cliff: false,
            });
            assert!(uncapped.total_converted > Cents(room));
            assert!(uncapped.lifetime_irmaa_delta > Cents::ZERO);
        }
    }

    #[test]
    fn a_fixed_ladder_caps_extra_conversions_after_rmds_and_the_saved_schedule() {
        let mut p = ladder_plan();
        p.people.truncate(1);
        p.roth_conversions = vec![
            Conversion {
                year: 2027,
                amount: Cents(500_000),
            },
            Conversion {
                year: 2028,
                amount: Cents(1_000_000),
            },
        ];
        let balances = BTreeMap::from([(1, Cents(20_000_000)), (2, Cents(26_500_000))]);
        let report = ladder_preview(
            &p,
            &balances,
            2027..=2029,
            RothLadderStrategy::FixedAnnual {
                annual_cap: Cents(i64::MAX),
            },
        );

        assert_eq!(report.years[0].rmd_before, Cents(1_000_000));
        assert_eq!(report.years[0].rmd_after, Cents(1_000_000));
        assert_eq!(report.total_converted, Cents(25_000_000));
        assert_eq!(report.years[0].planned_conversion, Cents(25_000_000));
        assert_eq!(report.years[1].planned_conversion, Cents::ZERO);
        assert_eq!(report.years[1].rmd_after, Cents::ZERO);
        assert!(report.years[1].rmd_before > Cents::ZERO);
        assert!(report.lifetime_tax_delta > Cents::ZERO);
        assert!(report.cumulative_rmd_delta < Cents::ZERO);
        assert!(
            report.ladder.ending_roth_share_percent > report.baseline.ending_roth_share_percent
        );
    }

    #[test]
    fn a_ladder_can_preview_a_first_roth_balance() {
        let mut p = ladder_plan();
        p.accounts.pop();
        p.people[0].birth_year = 1965;
        p.roth_conversions = vec![Conversion {
            year: 2027,
            amount: Cents(500_000),
        }];
        let balances = BTreeMap::from([(2, Cents(5_000_000)), (i64::MIN, Cents(20_000_000))]);
        let original = (p.clone(), balances.clone());
        let report = ladder_preview(
            &p,
            &balances,
            2027..=2027,
            RothLadderStrategy::FixedAnnual {
                annual_cap: Cents(1_000_000),
            },
        );

        assert_eq!(report.total_converted, Cents(1_000_000));
        assert!(report.uses_projected_roth_account);
        assert_eq!(report.ending_net_worth_delta, Cents::ZERO);
        assert_eq!(report.baseline.ending_roth_share_percent, Some(0.0));
        assert_eq!(report.ladder.ending_roth_share_percent, Some(20.0));
        assert_eq!((p, balances), original);
    }

    #[test]
    fn bracket_fill_accounts_for_traditional_withdrawals_needed_to_pay_tax() {
        let mut p = ladder_plan();
        p.people.truncate(1);
        p.people[0].birth_year = 1965;
        let balances = BTreeMap::from([(2, Cents(20_000_000))]);
        let report = ladder_preview(
            &p,
            &balances,
            2027..=2027,
            RothLadderStrategy::FillBracket {
                target_bracket_percent: 12,
                respect_irmaa_cliff: false,
            },
        );
        let first = &report.years[0];
        assert_eq!(first.baseline.marginal_federal_rate, 10);
        assert_eq!(first.ladder.marginal_federal_rate, 12);
        assert_eq!(first.planned_conversion, Cents(6_070_000));
        assert_eq!(first.tax_delta, Cents(580_000));
        assert_eq!(first.ladder.federal_headroom, Some(Cents::ZERO));

        let medicare_only = ladder_preview(
            &p,
            &balances,
            2027..=2027,
            RothLadderStrategy::StayBelowIrmaa,
        );
        assert_eq!(medicare_only.years[0].irmaa_premium_year, None);
        assert_eq!(medicare_only.total_converted, Cents::ZERO);
    }

    #[test]
    fn two_year_ladder_matches_a_scheduled_projection_and_reduces_lifetime_tax_and_rmds() {
        let mut p = ladder_plan();
        p.people.truncate(1);
        p.people[0].birth_year = 1957;
        p.state = Some("FL".into());
        p.years = 12;
        p.income = vec![Stream {
            start: "2030-01".into(),
            ..income(IncomeKind::Pension, 600_000)
        }];
        let balances = BTreeMap::from([(1, Cents(4_000_000)), (2, Cents(26_500_000))]);
        let report = ladder_preview(
            &p,
            &balances,
            2027..=2028,
            RothLadderStrategy::FixedAnnual {
                annual_cap: Cents(2_000_000),
            },
        );

        let mut with_conversions = p.clone();
        with_conversions.roth_conversions = (2027..=2028)
            .map(|year| Conversion {
                year,
                amount: Cents(2_000_000),
            })
            .collect();
        let baseline = retirement::project(&p, &balances).unwrap();
        let ladder = retirement::project(&with_conversions, &balances).unwrap();
        assert_eq!(report.total_converted, Cents(4_000_000));
        assert_eq!(report.baseline.lifetime_tax, baseline.lifetime_tax);
        assert_eq!(report.ladder.lifetime_tax, ladder.lifetime_tax);
        assert_eq!(
            report.lifetime_tax_delta,
            ladder.lifetime_tax - baseline.lifetime_tax
        );
        assert!(report.lifetime_tax_delta < Cents::ZERO);
        assert_eq!(report.years[3].year, 2030);
        assert_eq!(report.years[3].rmd_before, Cents(1_000_000));
        assert_eq!(report.years[3].rmd_after, Cents(849_057));
        assert_eq!(report.peak_rmd_delta, Cents(-150_943));
        assert_eq!(
            report.cumulative_rmd_delta,
            report
                .years
                .iter()
                .map(|row| row.rmd_after - row.rmd_before)
                .sum()
        );
        assert!(report.cumulative_rmd_delta < report.peak_rmd_delta);
        assert!(report.ending_net_worth_delta > Cents::ZERO);

        let default = roth_ladder(&p, &balances, 2028, None).unwrap();
        assert_eq!(
            (default.request.start_year, default.request.end_year),
            (2028, 2029)
        );
        let fallback = roth_ladder(&p, &balances, 2031, None).unwrap();
        assert_eq!(
            (fallback.request.start_year, fallback.request.end_year),
            (2031, 2035)
        );
    }

    #[test]
    fn ladder_uses_state_income_tax_in_every_state_and_dc() {
        let mut p = ladder_plan();
        p.people.truncate(1);
        p.people[0].birth_year = 1965;
        p.years = 1;
        let balances = BTreeMap::from([(1, Cents(20_000_000)), (2, Cents(20_000_000))]);
        let strategy = RothLadderStrategy::FixedAnnual {
            annual_cap: Cents(10_000_000),
        };
        for state in "AL AK AZ AR CA CO CT DE DC FL GA HI ID IL IN IA KS KY LA ME MD MA MI MN MS MO MT NE NV NH NJ NM NY NC ND OH OK OR PA RI SC SD TN TX UT VT VA WA WV WI WY".split_whitespace() {
            p.state = Some(state.into());
            let estimate = crate::state_tax::estimate(Some(state), crate::state_tax::Input {
                year: 2027,
                joint: false,
                filers: &[crate::state_tax::Filer { age: 62, blind: false, born_on_or_before_1939_01_01: false }],
                agi: 10_000_000,
                social_security: 0,
                taxable_social_security: 0,
                tax_exempt_interest: 0,
                override_bps: None,
            }).unwrap();
            let report = ladder_preview(&p, &balances, 2027..=2027, strategy);
            assert_eq!(report.lifetime_tax_delta, Cents(1_317_000 + estimate.tax as i64), "{state}");
        }
        p.state = Some("CA".into());
        p.state_tax_override_bps = Some(300);
        let report = ladder_preview(&p, &balances, 2027..=2027, strategy);
        assert_eq!(report.lifetime_tax_delta, Cents(1_617_000));
    }

    #[test]
    fn ladder_rejects_out_of_horizon_windows_and_invalid_strategy_limits() {
        let p = ladder_plan();
        let fixed = RothLadderStrategy::FixedAnnual {
            annual_cap: Cents(1),
        };
        for (start_year, end_year, strategy) in [
            (2026, 2027, fixed),
            (2027, 2030, fixed),
            (2029, 2027, fixed),
            (
                2027,
                2027,
                RothLadderStrategy::FixedAnnual {
                    annual_cap: Cents(-1),
                },
            ),
            (
                2027,
                2027,
                RothLadderStrategy::FillBracket {
                    target_bracket_percent: 13,
                    respect_irmaa_cliff: false,
                },
            ),
        ] {
            let request = Some(RothLadderRequest {
                start_year,
                end_year,
                strategy,
            });
            assert!(roth_ladder(&p, &BTreeMap::new(), 2027, request).is_err());
        }
    }

    #[test]
    fn paycheck_reconciles_income_rmd_withdrawals_tax_and_medicare() {
        let mut p = plan();
        p.people.truncate(1);
        p.accounts = vec![account(1, Bucket::Cash), account(2, Bucket::Traditional)];
        p.income = vec![
            income(IncomeKind::SocialSecurity, 200_000),
            income(IncomeKind::Pension, 100_000),
            income(IncomeKind::DeferredComp, 50_000),
            income(IncomeKind::Other, 25_000),
        ];
        p.state = Some("VA".into());
        p.state_tax_override_bps = Some(400);
        p.monthly_spending = Cents(500_000);
        p.part_b_monthly = Some(Cents(20_290));
        let balances = BTreeMap::from([(1, Cents(2_000_000)), (2, Cents(26_500_000))]);

        let report = project(&p, &balances, 2027, None).unwrap();
        let annual = |id| {
            report
                .paycheck
                .lines
                .iter()
                .find(|line| line.id == id)
                .unwrap()
                .annual
        };
        assert_eq!(annual("social_security"), Cents(2_400_000));
        assert_eq!(annual("pension"), Cents(1_200_000));
        assert_eq!(annual("deferred_comp"), Cents(600_000));
        assert_eq!(annual("other_income"), Cents(300_000));
        assert_eq!(annual("rmd"), Cents(1_000_000));
        assert_eq!(annual("gross"), Cents(5_500_000) + annual("cash"));
        assert!(annual("state_tax").is_negative());
        assert_eq!(annual("medicare"), Cents(-243_480));
        assert_eq!(
            annual("net_spendable"),
            annual("gross") + annual("federal_tax") + annual("state_tax") + annual("medicare")
        );
        assert_eq!(annual("net_spendable"), Cents(6_000_000));
        assert_eq!(annual("difference"), Cents::ZERO);
        assert_eq!(report.paycheck.accounts.len(), 2);
    }

    fn guardrail(report: &Cockpit, id: &str) -> Status {
        report
            .guardrails
            .iter()
            .find(|alert| alert.id == id)
            .unwrap()
            .status
    }

    #[test]
    fn rmd_card_flags_inherited_iras_and_labels_the_owner_only_scope() {
        let rmd_card = |p: &Plan, balances: &BTreeMap<i64, Cents>| {
            let report = project(p, balances, 2027, None).unwrap();
            let card = report
                .guardrails
                .into_iter()
                .find(|g| g.id == "rmd")
                .unwrap();
            (card.status, card.summary, card.metric)
        };
        let mut p = plan();
        p.accounts = vec![account(1, Bucket::Cash), account(2, Bucket::Traditional)];
        let balances = BTreeMap::from([(1, Cents(2_000_000)), (2, Cents(26_500_000))]);

        // Ordinary owner past RMD age: the calculation is unchanged.
        let (status, summary, metric) = rmd_card(&p, &balances);
        assert_eq!(status, Status::Ok);
        assert_eq!(metric, "$10000.00");
        assert!(summary.contains("owners' own IRAs only"), "{summary}");

        // Unclassified traditional account, owner below RMD age.
        p.people[0].birth_year = 1965;
        let (status, summary, metric) = rmd_card(&p, &balances);
        assert_eq!(status, Status::Ok);
        assert_eq!(metric, "None projected for owners");
        assert!(summary.contains("mark any inherited IRA"), "{summary}");

        // A funded inherited IRA owes a distribution the owner-age rules miss.
        p.accounts[1].inherited = true;
        let (status, summary, metric) = rmd_card(&p, &balances);
        assert_eq!(status, Status::Action);
        assert_eq!(metric, "Review inherited IRA");
        assert!(
            summary.contains("Account 2 is an inherited IRA"),
            "{summary}"
        );
        assert_ne!(metric, "None projected for owners");
    }

    #[test]
    fn an_early_market_loss_can_deplete_the_plan_without_changing_the_inputs() {
        let mut p = plan();
        p.years = 12;
        p.monthly_spending = Cents(50_000);
        p.accounts = vec![account(1, Bucket::Cash), account(2, Bucket::Taxable)];
        let balances = BTreeMap::from([(1, Cents(100_000)), (2, Cents(9_900_000))]);
        let original = (p.clone(), balances.clone());
        let forecast = |shock| {
            project(
                &p,
                &balances,
                2027,
                Some(WhatIf {
                    first_year_market_shock_percent: shock,
                    ..WhatIf::default()
                }),
            )
            .unwrap()
        };

        let base = forecast(0.0);
        let mild = forecast(-10.0);
        let severe = forecast(-40.0);
        assert_eq!(base.horizon.ending_balance, Cents(2_800_000));
        assert_eq!(mild.horizon.ending_balance, Cents(1_860_000));
        assert_eq!(
            mild.horizon.unshocked_ending_balance,
            base.horizon.ending_balance
        );
        assert_eq!(severe.horizon.depleted_year, Some(2037));
        assert_eq!(severe.horizon.ending_balance, Cents::ZERO);
        assert_eq!(guardrail(&base, "sequence"), Status::Ok);
        assert_eq!(guardrail(&mild, "sequence"), Status::Watch);
        assert_eq!(guardrail(&severe, "sequence"), Status::Action);
        assert!(!base.what_if_active && severe.what_if_active);
        assert_eq!((p, balances), original);
    }

    #[test]
    fn single_and_joint_tax_windows_keep_the_last_cent_below_an_irmaa_cliff() {
        for (joint, monthly, room, cliff, distance) in [
            (false, 900_000, 1_987_000, 10_900_001, 100_001),
            (true, 1_800_000, 3_498_000, 21_800_001, 200_001),
        ] {
            let mut p = plan();
            p.people.truncate(if joint { 2 } else { 1 });
            p.accounts = vec![
                account(1, Bucket::Cash),
                account(2, Bucket::Traditional),
                account(3, Bucket::Roth),
            ];
            p.income = vec![income(IncomeKind::Pension, monthly)];
            let balances = BTreeMap::from([(1, Cents(1_000_000)), (2, Cents(1_000_000))]);
            // Keep RMDs out of the test income while both filers qualify for Medicare.
            p.people[0].birth_year = 1960;
            p.people.last_mut().unwrap().birth_year = 1960;
            let forecast = |extra| {
                project(
                    &p,
                    &balances,
                    2027,
                    Some(WhatIf {
                        extra_roth_conversion_cents: extra,
                        ..WhatIf::default()
                    }),
                )
                .unwrap()
            };
            let base = forecast(0);
            let window = &base.tax_window;
            assert_eq!(window.joint, joint);
            assert_eq!(window.bracket_percent, 22);
            assert_eq!(window.bracket_room, Some(Cents(room)));
            assert_eq!(window.premium_year, 2029);
            assert_eq!(window.next_irmaa_cliff, Some(Cents(cliff)));
            assert_eq!(window.irmaa_distance, Some(Cents(distance)));
            assert_eq!(window.roth_conversion_headroom, Cents(distance - 1));
            assert_eq!(forecast(distance - 1).tax_window.irmaa_tier, 0);
            let crossed = forecast(distance);
            assert_eq!(crossed.tax_window.irmaa_tier, 1);
            assert_eq!(guardrail(&crossed, "roth"), Status::Action);
        }
    }

    #[test]
    fn spending_and_runway_alerts_change_across_their_thresholds() {
        let mut p = plan();
        p.accounts = vec![account(1, Bucket::Cash), account(2, Bucket::Taxable)];
        for (spending, cash, status) in [
            (250_000, 3_000_000, Status::Ok),
            (320_000, 2_400_000, Status::Watch),
            (375_000, 1_000_000, Status::Action),
        ] {
            p.monthly_spending = Cents(spending);
            let balances = BTreeMap::from([(1, Cents(cash)), (2, Cents(100_000_000 - cash))]);
            let report = project(&p, &balances, 2027, None).unwrap();
            assert_eq!(guardrail(&report, "spending"), status);
            assert_eq!(guardrail(&report, "cash"), status);
        }
    }

    #[test]
    fn the_saved_edits_only_change_recurring_spending_and_the_selected_conversion_year() {
        let mut p = plan();
        p.accounts = vec![
            account(1, Bucket::Cash),
            account(2, Bucket::Traditional),
            account(3, Bucket::Roth),
        ];
        p.monthly_spending = Cents(400_000);
        p.roth_conversions = vec![Conversion {
            year: 2028,
            amount: Cents(500_000),
        }];
        let balances = BTreeMap::from([(1, Cents(2_000_000)), (2, Cents(20_000_000))]);
        let overrides = WhatIf {
            spending_delta_percent: 10.0,
            retirement_year_shift: 1,
            first_year_market_shock_percent: -20.0,
            extra_roth_conversion_cents: 1_000_000,
        };
        let preview = project(&p, &balances, 2027, Some(overrides)).unwrap();
        assert_eq!(preview.paycheck.year, 2028);
        assert_eq!(preview.conversion_projected, Cents(1_500_000));
        let saved = plan_with_saved_changes(&p, 2027, overrides).unwrap();
        assert_eq!(
            saved,
            Plan {
                monthly_spending: Cents(440_000),
                roth_conversions: vec![Conversion {
                    year: 2028,
                    amount: Cents(1_500_000)
                }],
                ..p
            }
        );
    }
}
