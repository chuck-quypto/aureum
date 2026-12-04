//! 12-month retirement cash-flow and federal tax-payment calendar.

use super::plan_for_paycheck;
use crate::{
    Cents,
    retirement::{self, Bucket, MAX_PROJECTION_CENTS, Plan, Result, Tables},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const AMOUNT_ERROR: &str = "The cash-flow calendar amounts are too large to calculate.";

pub(super) const MONTH_LABELS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CashFlowCalendarRequest {
    pub year: Option<i32>,
    pub opening_cash_buffer_cents: Option<Cents>,
    pub minimum_buffer_months: u8,
    pub use_quarterly_estimated_tax: bool,
}

impl Default for CashFlowCalendarRequest {
    fn default() -> Self {
        Self {
            year: None,
            opening_cash_buffer_cents: None,
            minimum_buffer_months: 3,
            use_quarterly_estimated_tax: true,
        }
    }
}

impl CashFlowCalendarRequest {
    pub fn validate(self) -> Result<()> {
        if let Some(year) = self.year
            && !(1900..=2200).contains(&year)
        {
            return Err("Choose a calendar year between 1900 and 2200.".into());
        }
        if let Some(cash) = self.opening_cash_buffer_cents
            && !(0..=MAX_PROJECTION_CENTS).contains(&cash.0)
        {
            return Err(
                "Set the opening cash buffer to $0 or more within projection limits.".into(),
            );
        }
        if !(1..=24).contains(&self.minimum_buffer_months) {
            return Err("Set the minimum cash buffer between 1 and 24 months.".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CalendarMonthRow {
    pub month: u8,
    pub label: String,
    pub inflows_cents: Cents,
    pub spending_cents: Cents,
    pub medicare_and_irmaa_cents: Cents,
    pub federal_tax_payment_cents: Cents,
    pub net_cash_change_cents: Cents,
    pub ending_cash_buffer_cents: Cents,
    pub below_minimum_buffer: bool,
    pub tax_due_label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CashFlowCalendarReport {
    pub year: i32,
    pub opening_cash_buffer_cents: Cents,
    pub minimum_buffer_cents: Cents,
    pub total_inflows_cents: Cents,
    pub total_spending_cents: Cents,
    pub total_medicare_and_irmaa_cents: Cents,
    pub total_federal_tax_cents: Cents,
    pub lowest_cash_buffer_cents: Cents,
    pub lowest_buffer_month: u8,
    pub months_below_buffer: u8,
    pub months: Vec<CalendarMonthRow>,
    pub summary_note: String,
}

pub fn cash_flow_calendar(
    plan: &Plan,
    balances: &BTreeMap<i64, Cents>,
    upcoming_year: i32,
    request: CashFlowCalendarRequest,
) -> Result<CashFlowCalendarReport> {
    request.validate()?;
    let base = plan_for_paycheck(plan, upcoming_year, 0)?;
    let target_year = request.year.unwrap_or(base.first_year);
    if target_year < plan.first_year {
        return Err(format!(
            "The plan starts in {}. Choose a calendar year within the plan.",
            plan.first_year
        ));
    }
    let scenario = if target_year == base.first_year {
        base
    } else {
        plan_for_paycheck(plan, target_year, 0)?
    };
    let projection = retirement::paycheck_projection(&scenario, balances, 0.0)?;
    let row = projection
        .years
        .first()
        .ok_or("The cash-flow projection has no modeled year.")?;
    let tables = Tables::load()?;
    let irmaa_cents = tables.irmaa_for_income_year(&scenario, row.year, row.agi);

    let opening_cash_buffer_cents = match request.opening_cash_buffer_cents {
        Some(override_cents) => override_cents,
        None => sum_cash_accounts(plan, balances)?,
    };

    let total_inflows_cents = checked_sum([
        row.social_security,
        row.other_income,
        row.rmd,
        row.withdrawn,
    ])?;
    let total_spending_cents = row.spending;
    let total_medicare_and_irmaa_cents =
        row.medicare.checked_add(irmaa_cents).ok_or(AMOUNT_ERROR)?;
    let total_federal_tax_cents = row.federal_tax;
    let minimum_buffer_cents = scaled_months(total_spending_cents, request.minimum_buffer_months)?;

    let monthly_inflows = split_even_12(total_inflows_cents)?;
    let monthly_spending = split_even_12(total_spending_cents)?;
    let monthly_medicare = split_even_12(total_medicare_and_irmaa_cents)?;
    let (monthly_tax, tax_labels) =
        schedule_federal_tax(total_federal_tax_cents, request.use_quarterly_estimated_tax)?;

    let mut months = Vec::with_capacity(12);
    let mut running_cash = i128::from(opening_cash_buffer_cents.0);
    let mut lowest_cash_buffer_cents = Cents::ZERO;
    let mut lowest_buffer_month = 1u8;
    let mut months_below_buffer = 0u8;

    for i in 0..12 {
        let inflows_cents = monthly_inflows[i];
        let spending_cents = monthly_spending[i];
        let medicare_and_irmaa_cents = monthly_medicare[i];
        let federal_tax_payment_cents = monthly_tax[i];
        let net = i128::from(inflows_cents.0)
            - i128::from(spending_cents.0)
            - i128::from(medicare_and_irmaa_cents.0)
            - i128::from(federal_tax_payment_cents.0);
        let net_cash_change_cents = Cents(i64::try_from(net).map_err(|_| AMOUNT_ERROR)?);
        running_cash = running_cash.checked_add(net).ok_or(AMOUNT_ERROR)?;
        let ending_cash_buffer_cents =
            Cents(i64::try_from(running_cash).map_err(|_| AMOUNT_ERROR)?);
        let below_minimum_buffer = ending_cash_buffer_cents < minimum_buffer_cents;
        if below_minimum_buffer {
            months_below_buffer += 1;
        }
        let month_num = (i + 1) as u8;
        if i == 0 || ending_cash_buffer_cents < lowest_cash_buffer_cents {
            lowest_cash_buffer_cents = ending_cash_buffer_cents;
            lowest_buffer_month = month_num;
        }
        months.push(CalendarMonthRow {
            month: month_num,
            label: MONTH_LABELS[i].to_owned(),
            inflows_cents,
            spending_cents,
            medicare_and_irmaa_cents,
            federal_tax_payment_cents,
            net_cash_change_cents,
            ending_cash_buffer_cents,
            below_minimum_buffer,
            tax_due_label: tax_labels[i].clone(),
        });
    }

    let lowest_label = MONTH_LABELS[usize::from(lowest_buffer_month - 1)];
    let timing_note = if request.use_quarterly_estimated_tax {
        "Federal income tax is scheduled across four quarterly IRS estimated dates (Apr, Jun, Sep, and a Dec reserve for Jan 15)."
    } else {
        "Federal income tax is spread evenly across all 12 months to mirror monthly withholding."
    };
    let buffer_note = if months_below_buffer == 0 {
        format!(
            "All 12 months remain at or above the {}-month minimum cash buffer ({}); the lowest point is {} in {}.",
            request.minimum_buffer_months,
            minimum_buffer_cents.usd(),
            lowest_cash_buffer_cents.usd(),
            lowest_label,
        )
    } else {
        format!(
            "{months_below_buffer} of 12 months dip below the {}-month minimum cash buffer ({}), reaching a low of {} in {}.",
            request.minimum_buffer_months,
            minimum_buffer_cents.usd(),
            lowest_cash_buffer_cents.usd(),
            lowest_label,
        )
    };
    let mut summary_note = format!("{timing_note} {buffer_note}");
    if irmaa_cents > Cents::ZERO {
        summary_note.push_str(&format!(
            " Medicare & IRMAA includes an estimated {} annual surcharge from {} income.",
            irmaa_cents.usd(),
            row.year
        ));
    }
    if row.state_tax > Cents::ZERO {
        summary_note.push_str(&format!(
            " State income tax ({}) is not included in the federal payment schedule.",
            row.state_tax.usd()
        ));
    }

    Ok(CashFlowCalendarReport {
        year: row.year,
        opening_cash_buffer_cents,
        minimum_buffer_cents,
        total_inflows_cents,
        total_spending_cents,
        total_medicare_and_irmaa_cents,
        total_federal_tax_cents,
        lowest_cash_buffer_cents,
        lowest_buffer_month,
        months_below_buffer,
        months,
        summary_note,
    })
}

fn sum_cash_accounts(plan: &Plan, balances: &BTreeMap<i64, Cents>) -> Result<Cents> {
    let total = plan
        .accounts
        .iter()
        .filter(|account| account.bucket == Bucket::Cash)
        .try_fold(Cents::ZERO, |sum, account| {
            sum.checked_add(account.opening_balance(balances))
        })
        .ok_or(AMOUNT_ERROR)?;
    if total.0 > MAX_PROJECTION_CENTS {
        return Err(AMOUNT_ERROR.into());
    }
    Ok(total)
}

fn checked_sum<const N: usize>(values: [Cents; N]) -> Result<Cents> {
    values
        .into_iter()
        .try_fold(Cents::ZERO, Cents::checked_add)
        .ok_or_else(|| AMOUNT_ERROR.into())
}

fn scaled_months(annual_spending: Cents, months: u8) -> Result<Cents> {
    let scaled = (i128::from(annual_spending.0) * i128::from(months) + 6) / 12;
    i64::try_from(scaled)
        .map(Cents)
        .map_err(|_| AMOUNT_ERROR.into())
}

fn split_even_12(total: Cents) -> Result<[Cents; 12]> {
    let total = i128::from(total.0);
    let base = total / 12;
    let rem = total % 12;
    let rem_abs = rem.unsigned_abs();
    let step = rem.signum();
    let mut out = [Cents::ZERO; 12];
    for (i, slot) in out.iter_mut().enumerate() {
        let extra = if (i as u128) < rem_abs { step } else { 0 };
        let value = base.checked_add(extra).ok_or(AMOUNT_ERROR)?;
        *slot = Cents(i64::try_from(value).map_err(|_| AMOUNT_ERROR)?);
    }
    Ok(out)
}

fn schedule_federal_tax(
    total_tax: Cents,
    use_quarterly: bool,
) -> Result<([Cents; 12], [Option<String>; 12])> {
    let mut labels: [Option<String>; 12] = Default::default();
    if !use_quarterly {
        return Ok((split_even_12(total_tax)?, labels));
    }
    let total = i128::from(total_tax.0);
    let quarter = total / 4;
    let remainder = total % 4;
    let first = i64::try_from(quarter.checked_add(remainder).ok_or(AMOUNT_ERROR)?)
        .map_err(|_| AMOUNT_ERROR)?;
    let rest = i64::try_from(quarter).map_err(|_| AMOUNT_ERROR)?;
    let mut payments = [Cents::ZERO; 12];
    payments[3] = Cents(first);
    payments[5] = Cents(rest);
    payments[8] = Cents(rest);
    payments[11] = Cents(rest);
    if total_tax > Cents::ZERO {
        labels[3] = Some("Q1 IRS estimated tax (Apr 15)".into());
        labels[5] = Some("Q2 IRS estimated tax (Jun 15)".into());
        labels[8] = Some("Q3 IRS estimated tax (Sep 15)".into());
        labels[11] = Some("Q4 IRS estimated tax reserve (Jan 15)".into());
    }
    Ok((payments, labels))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cockpit::{CheckInRequest, CheckInSnapshots, checkin_packet};
    use crate::retirement::{
        Assumptions, Conversion, IncomeKind, Person, PlanAccount, Stream, TwoBudgetPlan,
    };

    fn sample_plan() -> (Plan, BTreeMap<i64, Cents>) {
        let plan = Plan {
            name: "Synthetic calendar test".into(),
            dollars_year: 2026,
            first_year: 2027,
            years: 10,
            people: vec![Person {
                id: "a".into(),
                name: "Person A".into(),
                birth_year: 1960,
                through_age: None,
            }],
            accounts: vec![
                PlanAccount {
                    account_id: 1,
                    name: "Synthetic checking".into(),
                    owner: "a".into(),
                    bucket: Bucket::Cash,
                    stocks_percent: 0.0,
                    gain_percent: None,
                    inherited: false,
                },
                PlanAccount {
                    account_id: 2,
                    name: "Synthetic IRA".into(),
                    owner: "a".into(),
                    bucket: Bucket::Traditional,
                    stocks_percent: 50.0,
                    gain_percent: None,
                    inherited: false,
                },
                PlanAccount {
                    account_id: 3,
                    name: "Synthetic Roth".into(),
                    owner: "a".into(),
                    bucket: Bucket::Roth,
                    stocks_percent: 60.0,
                    gain_percent: None,
                    inherited: false,
                },
            ],
            income: vec![
                Stream {
                    id: "ss-a".into(),
                    name: "Social Security A".into(),
                    kind: IncomeKind::SocialSecurity,
                    owner: "a".into(),
                    monthly: Cents(200_003),
                    start: "2026-01".into(),
                    end: None,
                    cola: false,
                    earns_percent: None,
                    already_paying: None,
                },
                Stream {
                    id: "pen-a".into(),
                    name: "Synthetic pension".into(),
                    kind: IncomeKind::Pension,
                    owner: "a".into(),
                    monthly: Cents(350_005),
                    start: "2026-01".into(),
                    end: None,
                    cola: false,
                    earns_percent: None,
                    already_paying: None,
                },
            ],
            monthly_spending: Cents(500_007),
            assumptions: Assumptions {
                inflation_percent: 0.0,
                stocks_return_percent: 5.0,
                bonds_return_percent: 3.0,
                cash_return_percent: 1.0,
                ..Assumptions::default()
            },
            withdrawal_order: Bucket::DEFAULT_ORDER.to_vec(),
            roth_conversions: vec![],
            state: None,
            state_tax_override_bps: None,
            filing_status: Some("single".into()),
            survivor_spending_percent: 80.0,
            spending: Default::default(),
            part_b_monthly: Some(Cents(20_001)),
            two_budgets: None,
        };
        let balances = BTreeMap::from([
            (1, Cents(2_500_000)),
            (2, Cents(50_000_000)),
            (3, Cents(10_000_000)),
        ]);
        (plan, balances)
    }

    #[test]
    fn twelve_monthly_rows_sum_identically_to_annual_totals_without_drift() {
        let (plan, balances) = sample_plan();
        for quarterly in [true, false] {
            let report = cash_flow_calendar(
                &plan,
                &balances,
                2027,
                CashFlowCalendarRequest {
                    use_quarterly_estimated_tax: quarterly,
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(report.months.len(), 12);
            assert_eq!(
                report
                    .months
                    .iter()
                    .map(|row| row.label.as_str())
                    .collect::<Vec<_>>(),
                MONTH_LABELS
            );
            assert_eq!(
                report
                    .months
                    .iter()
                    .map(|row| row.month)
                    .collect::<Vec<_>>(),
                (1..=12).collect::<Vec<_>>()
            );

            let sum_inflows: Cents = report.months.iter().map(|r| r.inflows_cents).sum();
            let sum_spending: Cents = report.months.iter().map(|r| r.spending_cents).sum();
            let sum_medicare: Cents = report
                .months
                .iter()
                .map(|r| r.medicare_and_irmaa_cents)
                .sum();
            let sum_tax: Cents = report
                .months
                .iter()
                .map(|r| r.federal_tax_payment_cents)
                .sum();
            let sum_net: Cents = report.months.iter().map(|r| r.net_cash_change_cents).sum();

            assert_eq!(sum_inflows, report.total_inflows_cents);
            assert_eq!(sum_spending, report.total_spending_cents);
            assert_eq!(sum_medicare, report.total_medicare_and_irmaa_cents);
            assert_eq!(sum_tax, report.total_federal_tax_cents);
            assert_eq!(
                sum_net,
                report.total_inflows_cents
                    - report.total_spending_cents
                    - report.total_medicare_and_irmaa_cents
                    - report.total_federal_tax_cents
            );
            assert_eq!(
                report.months.last().unwrap().ending_cash_buffer_cents,
                report.opening_cash_buffer_cents + sum_net
            );
        }
    }

    #[test]
    fn quarterly_vs_withholding_schedules_match_irs_months_and_put_remainder_in_april() {
        let (mut plan, balances) = sample_plan();
        // Add a Roth conversion whose tax leaves a non-zero remainder mod 4 when applicable,
        // and directly verify schedule_federal_tax remainder handling too.
        plan.roth_conversions.push(Conversion {
            year: 2027,
            amount: Cents(1_000_003),
        });
        let quarterly = cash_flow_calendar(
            &plan,
            &balances,
            2027,
            CashFlowCalendarRequest {
                use_quarterly_estimated_tax: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(quarterly.total_federal_tax_cents > Cents::ZERO);
        let q_months: Vec<u8> = quarterly
            .months
            .iter()
            .filter(|r| r.federal_tax_payment_cents > Cents::ZERO)
            .map(|r| r.month)
            .collect();
        assert_eq!(q_months, vec![4, 6, 9, 12]);
        for m in [4usize, 6, 9, 12] {
            assert!(quarterly.months[m - 1].tax_due_label.is_some());
        }
        for m in [1usize, 2, 3, 5, 7, 8, 10, 11] {
            assert_eq!(
                quarterly.months[m - 1].federal_tax_payment_cents,
                Cents::ZERO
            );
            assert!(quarterly.months[m - 1].tax_due_label.is_none());
        }

        let withholding = cash_flow_calendar(
            &plan,
            &balances,
            2027,
            CashFlowCalendarRequest {
                use_quarterly_estimated_tax: false,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            withholding.total_federal_tax_cents,
            quarterly.total_federal_tax_cents
        );
        assert!(
            withholding
                .months
                .iter()
                .all(|r| r.federal_tax_payment_cents > Cents::ZERO && r.tax_due_label.is_none())
        );

        let (payments, labels) = schedule_federal_tax(Cents(1_003), true).unwrap();
        assert_eq!(payments[3], Cents(253)); // Apr gets 250 + 3 remainder cents
        assert_eq!(payments[5], Cents(250));
        assert_eq!(payments[8], Cents(250));
        assert_eq!(payments[11], Cents(250));
        assert!(labels[3].is_some());
        assert!(labels[11].as_deref().unwrap().contains("Q4"));
    }

    #[test]
    fn low_buffer_alerts_and_opening_cash_override_work() {
        let (mut plan, balances) = sample_plan();
        // Trigger IRMAA and higher quarterly tax spikes while keeping a tight opening buffer.
        plan.roth_conversions.push(Conversion {
            year: 2027,
            amount: Cents(12_000_000),
        });
        let report = cash_flow_calendar(
            &plan,
            &balances,
            2027,
            CashFlowCalendarRequest {
                opening_cash_buffer_cents: Some(Cents(500_000)),
                minimum_buffer_months: 6,
                use_quarterly_estimated_tax: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(report.opening_cash_buffer_cents, Cents(500_000));
        assert_eq!(
            report.minimum_buffer_cents,
            Cents(i64::try_from((i128::from(report.total_spending_cents.0) * 6 + 6) / 12).unwrap())
        );
        assert!(report.months_below_buffer > 0);
        assert!(report.lowest_cash_buffer_cents < report.minimum_buffer_cents);
        assert_eq!(
            report
                .months
                .iter()
                .filter(|r| r.below_minimum_buffer)
                .count(),
            usize::from(report.months_below_buffer)
        );
        assert!((1..=12).contains(&report.lowest_buffer_month));

        // Default opening buffer sums Cash accounts from balances ($25,000.00).
        let default_report =
            cash_flow_calendar(&plan, &balances, 2027, CashFlowCalendarRequest::default()).unwrap();
        assert_eq!(default_report.opening_cash_buffer_cents, Cents(2_500_000));
    }

    #[test]
    fn calendar_includes_irmaa_for_income_year_and_preserves_multi_year_spend_down() {
        let (mut plan, balances) = sample_plan();
        plan.two_budgets = Some(TwoBudgetPlan {
            everyday_monthly: Cents(400_000),
            decum_rate_percent: 4.0,
            projects: Vec::new(),
            spend_down: true,
        });
        plan.roth_conversions.push(Conversion {
            year: 2027,
            amount: Cents(10_000_000),
        });
        let report =
            cash_flow_calendar(&plan, &balances, 2027, CashFlowCalendarRequest::default()).unwrap();
        let total_balance: i64 = balances.values().map(|c| c.0).sum();
        assert!(
            report.total_spending_cents.0 < total_balance / 2,
            "multi-year spend_down must not liquidate the entire portfolio in year 1: {}",
            report.total_spending_cents
        );
        // Person A (1960) turns 69 in 2029 (2027 + 2), so IRMAA applies on 2027 MAGI.
        assert!(report.total_medicare_and_irmaa_cents > Cents(20_001 * 12));
    }

    #[test]
    fn request_defaults_bounds_and_overflow_checks_are_strict() {
        assert_eq!(
            serde_json::from_str::<CashFlowCalendarRequest>("{}").unwrap(),
            CashFlowCalendarRequest::default()
        );
        assert!(serde_json::from_str::<CashFlowCalendarRequest>(r#"{"extra":1}"#).is_err());

        for invalid in [
            CashFlowCalendarRequest {
                year: Some(1899),
                ..Default::default()
            },
            CashFlowCalendarRequest {
                year: Some(2201),
                ..Default::default()
            },
            CashFlowCalendarRequest {
                opening_cash_buffer_cents: Some(Cents(-1)),
                ..Default::default()
            },
            CashFlowCalendarRequest {
                opening_cash_buffer_cents: Some(Cents(MAX_PROJECTION_CENTS + 1)),
                ..Default::default()
            },
            CashFlowCalendarRequest {
                minimum_buffer_months: 0,
                ..Default::default()
            },
            CashFlowCalendarRequest {
                minimum_buffer_months: 25,
                ..Default::default()
            },
        ] {
            assert!(invalid.validate().is_err());
        }

        let (plan, balances) = sample_plan();
        assert!(
            cash_flow_calendar(
                &plan,
                &balances,
                2027,
                CashFlowCalendarRequest {
                    year: Some(2026),
                    ..Default::default()
                },
            )
            .is_err()
        );
        assert!(
            cash_flow_calendar(
                &plan,
                &balances,
                2027,
                CashFlowCalendarRequest {
                    year: Some(2040),
                    ..Default::default()
                },
            )
            .is_err()
        );
        let overflow_balances =
            BTreeMap::from([(1, Cents(MAX_PROJECTION_CENTS)), (2, Cents(1_000_000))]);
        assert!(
            cash_flow_calendar(
                &plan,
                &overflow_balances,
                2027,
                CashFlowCalendarRequest::default()
            )
            .is_err()
        );
    }

    #[test]
    fn checkin_packet_includes_calendar_and_escapes_html() {
        let (mut plan, balances) = sample_plan();
        plan.name = "<script src=\"https://example.invalid\"></script>".into();
        let packet = checkin_packet(
            &plan,
            &balances,
            &BTreeMap::new(),
            2027,
            "2026-12-02",
            CheckInRequest {
                calendar: Some(CashFlowCalendarRequest::default()),
                ..Default::default()
            },
            CheckInSnapshots::default(),
        )
        .unwrap();
        assert!(
            packet
                .markdown
                .contains("12-Month Cash-Flow & Tax Calendar")
        );
        assert!(
            packet
                .html
                .contains("<h2>12-Month Cash-Flow &amp; Tax Calendar</h2>")
        );
        for label in MONTH_LABELS {
            assert!(packet.markdown.contains(&format!("| {label} |")));
            assert!(
                packet
                    .html
                    .contains(&format!("<th scope=\"row\">{label}</th>"))
            );
        }
        assert!(packet.html.contains("&lt;script"));
        assert!(!packet.html.contains("<script"));
        assert!(!packet.html.contains("<a "));
        assert!(!packet.html.contains("href="));
        assert!(!packet.html.contains("https://"));
    }
}
